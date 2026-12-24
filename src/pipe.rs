//! The engine's socket on Windows, where it is a named pipe.

use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    net::Shutdown,
    os::windows::{
        ffi::OsStrExt as _,
        fs::OpenOptionsExt as _,
        io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
    },
    path::Path,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use sha2::{Digest as _, Sha256};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY,
            ERROR_PIPE_NOT_CONNECTED, HANDLE, WAIT_TIMEOUT,
        },
        Storage::FileSystem::{FILE_FLAG_OVERLAPPED, ReadFile, SECURITY_IDENTIFICATION, WriteFile},
        System::{
            IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
            Pipes::WaitNamedPipeW,
            Threading::{CreateEventW, INFINITE},
        },
    },
    core::BOOL,
};

const SECRET_BYTES: usize = 32;
const BUSY_TIMEOUT_MS: u32 = 2000;

/// Works like a `UnixStream`. Reads and writes overlap, because Windows would
/// otherwise hold back a write for as long as a read waits.
pub struct Pipe(Arc<Shared>);

struct Shared {
    file: File,
    closed: AtomicBool,
    read_timeout_ms: AtomicU32,
}

impl Pipe {
    /// Connects to the engine that listens at a socket path. The secret next to that
    /// path is part of the pipe's name. It isn't sent: the engine would then take it as
    /// the only proof, and skip the one that also shows who the engine is.
    pub fn connect(socket: impl AsRef<Path>) -> io::Result<Self> {
        let socket = socket.as_ref();
        let mut secret_file = OsString::from(socket);
        secret_file.push(".secret");
        let secret = fs::read(secret_file)?;
        if secret.len() != SECRET_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the engine's socket secret is invalid",
            ));
        }
        Self::open(&name(socket, &secret)?)
    }

    fn open(name: &str) -> io::Result<Self> {
        let open = || {
            OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                // The other side may learn who we are, but can't act as us.
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(name)
        };
        let file = match open() {
            Err(error) if is(&error, ERROR_PIPE_BUSY) => {
                let wide: Vec<u16> = OsString::from(name).encode_wide().chain([0]).collect();
                // SAFETY: the name ends with a null and outlives the call.
                if unsafe { WaitNamedPipeW(wide.as_ptr(), BUSY_TIMEOUT_MS) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                open()?
            }
            opened => opened?,
        };
        Ok(Self(Arc::new(Shared {
            file,
            closed: AtomicBool::new(false),
            read_timeout_ms: AtomicU32::new(INFINITE),
        })))
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(self.0.clone()))
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        let timeout = timeout.map_or(INFINITE, |timeout| timeout.as_millis() as u32);
        self.0.read_timeout_ms.store(timeout, Ordering::Relaxed);
        Ok(())
    }

    /// Ends reads and writes in all clones, also those that wait.
    pub fn shutdown(&self, _: Shutdown) -> io::Result<()> {
        self.0.closed.store(true, Ordering::SeqCst);
        // SAFETY: the handle is open. Without an operation, this cancels all of them.
        let cancelled = unsafe { CancelIoEx(self.0.file.as_raw_handle(), ptr::null()) };
        if cancelled == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Runs one read or write to its end and returns how many bytes it moved.
    fn transfer(
        &self,
        timeout_ms: u32,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> BOOL,
    ) -> io::Result<usize> {
        let pipe = self.0.file.as_raw_handle();
        // SAFETY: null stands for the default security and for no name.
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the event was just created, and nothing else owns it.
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        let mut overlapped = OVERLAPPED {
            hEvent: event.as_raw_handle(),
            ..Default::default()
        };
        let overlapped = &raw mut overlapped;
        if start(pipe, overlapped) == 0 {
            let error = io::Error::last_os_error();
            if !is(&error, ERROR_IO_PENDING) {
                return Err(error);
            }
        }
        // From here on, Windows uses the buffer and `overlapped` until the operation
        // ended, so every way out of this function waits for that.
        if self.0.closed.load(Ordering::SeqCst) {
            // A shutdown may have come before the start and missed this operation.
            // SAFETY: the handle is open, and `overlapped` is alive.
            unsafe { CancelIoEx(pipe, overlapped) };
        }
        let mut moved = 0;
        // SAFETY: as above.
        if unsafe { GetOverlappedResultEx(pipe, overlapped, &mut moved, timeout_ms, 0) } != 0 {
            return Ok(moved as usize);
        }
        let error = io::Error::last_os_error();
        if !is(&error, WAIT_TIMEOUT) {
            return Err(error);
        }
        // SAFETY: as above. The second call waits for the end.
        unsafe {
            CancelIoEx(pipe, overlapped);
            if GetOverlappedResult(pipe, overlapped, &mut moved, 1) != 0 {
                return Ok(moved as usize);
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let timeout = self.0.read_timeout_ms.load(Ordering::Relaxed);
        let length = buffer.len().try_into().unwrap_or(u32::MAX);
        let read = self.transfer(timeout, |pipe, overlapped| {
            // SAFETY: `transfer` returns after the operation ended, so the buffer is alive.
            unsafe {
                ReadFile(
                    pipe,
                    buffer.as_mut_ptr(),
                    length,
                    ptr::null_mut(),
                    overlapped,
                )
            }
        });
        match read {
            Err(error)
                if is(&error, ERROR_BROKEN_PIPE)
                    || is(&error, ERROR_PIPE_NOT_CONNECTED)
                    || is(&error, ERROR_OPERATION_ABORTED) =>
            {
                Ok(0)
            }
            read => read,
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let length = bytes.len().try_into().unwrap_or(u32::MAX);
        self.transfer(INFINITE, |pipe, overlapped| {
            // SAFETY: `transfer` returns after the operation ended, so the bytes are alive.
            unsafe { WriteFile(pipe, bytes.as_ptr(), length, ptr::null_mut(), overlapped) }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn is(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == Some(code as i32)
}

/// The engine's name for the pipe of a socket path.
fn name(socket: &Path, secret: &[u8]) -> io::Result<String> {
    let path = std::path::absolute(socket)?;
    let path = path.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
    let digest = Sha256::new()
        .chain_update(path.to_lowercase())
        .chain_update(secret)
        .finalize();
    let digest = hex::encode(digest);
    Ok(format!(r"\\.\pipe\senpi-rpc-{}", &digest[..32]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE},
    };

    #[test]
    fn names_a_pipe_like_the_engine() {
        let expected = Sha256::digest(b"c:\\a b\\rpc.sockkey");
        let expected = format!(r"\\.\pipe\senpi-rpc-{}", &hex::encode(expected)[..32]);
        let name = name(Path::new("C:/A b/x/../rpc.sock"), b"key").unwrap();
        assert_eq!(name, expected);
    }

    /// The server's end, and this side's.
    fn pair(test: &str) -> (File, Pipe) {
        let name = format!(r"\\.\pipe\omo-client-{test}-{}", std::process::id());
        let wide: Vec<u16> = OsString::from(&name).encode_wide().chain([0]).collect();
        // SAFETY: the name ends with a null, and null stands for the default security.
        let server = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE,
                1,
                64,
                64,
                0,
                ptr::null(),
            )
        };
        assert_ne!(server, INVALID_HANDLE_VALUE);
        // SAFETY: the pipe was just created, and nothing else owns it.
        let server = unsafe { File::from_raw_handle(server) };
        (server, Pipe::open(&name).unwrap())
    }

    #[test]
    fn writes_while_a_read_waits() {
        let (mut server, mut writer) = pair("duplex");
        let mut reader = writer.try_clone().unwrap();
        // The server answers only after the write, so the read has to wait for it.
        let reading = thread::spawn(move || {
            let mut answer = [0; 2];
            reader.read_exact(&mut answer).map(|()| answer)
        });
        writer.write_all(b"ping").unwrap();
        let mut asked = [0; 4];
        server.read_exact(&mut asked).unwrap();
        server.write_all(b"ok").unwrap();
        assert_eq!(
            (&asked, &reading.join().unwrap().unwrap()),
            (b"ping", b"ok")
        );
    }

    #[test]
    fn a_read_ends_on_shutdown_and_on_timeout() {
        let (_server, pipe) = pair("shutdown");
        let mut reader = pipe.try_clone().unwrap();
        reader
            .set_read_timeout(Some(Duration::from_millis(1)))
            .unwrap();
        let late = reader.read(&mut [0; 1]).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);

        reader.set_read_timeout(None).unwrap();
        let reading = thread::spawn(move || reader.read(&mut [0; 1]));
        // Fails if the read didn't start yet. Then it sees that the pipe is closed.
        let _ = pipe.shutdown(Shutdown::Both);
        assert_eq!(reading.join().unwrap().unwrap(), 0);
    }
}
