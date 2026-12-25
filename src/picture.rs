//! Decoded images. GPUI keeps the ones it decodes itself until the app quits, and a
//! screenshot takes megabytes, so these go away with the view that shows them.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Image, IntoElement, ObjectFit, ParentElement as _,
    Render, RenderImage, Styled as _, StyledImage as _, SvgRenderer, Task, Window, div, img,
    prelude::FluentBuilder as _,
};
use image::{Frame, ImageBuffer, Rgba, imageops};

/// Enough pixels for a thumbnail with the largest text size on a sharp screen.
pub const THUMBNAIL: u32 = 256;

pub struct Picture {
    /// None until the image is decoded.
    decoded: Option<Result<Arc<RenderImage>>>,
    _decoding: Task<()>,
}

impl Picture {
    /// Decodes an image in the background. With a limit, no side gets longer than that.
    pub fn new(image: Arc<Image>, limit: Option<u32>, cx: &mut App) -> Entity<Self> {
        let renderer = cx.svg_renderer();
        let decoding = cx.background_spawn(async move { decode(&image, limit, renderer) });
        cx.new(|cx| {
            cx.on_release(|this: &mut Self, cx| {
                if let Some(Ok(image)) = this.decoded.take() {
                    cx.drop_image(image, None);
                }
            })
            .detach();
            Self {
                decoded: None,
                _decoding: cx.spawn(async move |this, cx| {
                    let decoded = decoding.await;
                    // Fails only if nothing shows the image anymore.
                    let _ = this.update(cx, |this, cx| {
                        this.decoded = Some(decoded);
                        cx.notify();
                    });
                }),
            }
        })
    }
}

impl Render for Picture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().map(|frame| match &self.decoded {
            None => frame,
            Some(Ok(image)) => frame.child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            ),
            Some(Err(_)) => frame.child("Could not display image."),
        })
    }
}

fn decode(image: &Image, limit: Option<u32>, renderer: SvgRenderer) -> Result<Arc<RenderImage>> {
    let full = image.to_image_data(renderer)?;
    let size = full.size(0);
    let (width, height) = (size.width.0 as u32, size.height.0 as u32);
    let longest = width.max(height);
    let Some(limit) = limit.filter(|limit| longest > *limit) else {
        return Ok(full);
    };
    let bytes = full.as_bytes(0).context("the image has no pixels")?;
    // The channels are in another order, which doesn't matter for scaling.
    let pixels = ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, bytes)
        .context("the image has too few pixels")?;
    let scaled = |side: u32| (side as u64 * limit as u64 / longest as u64).max(1) as u32;
    let small = imageops::thumbnail(&pixels, scaled(width), scaled(height));
    Ok(Arc::new(RenderImage::new(vec![Frame::new(small)])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{ImageFormat, TestAppContext};

    #[gpui_kit::test]
    fn thumbnails_are_small_and_keep_their_shape(cx: &mut TestAppContext) {
        let mut png = std::io::Cursor::new(Vec::new());
        ImageBuffer::from_pixel(1024, 512, Rgba([9_u8, 9, 9, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let image = Arc::new(Image::from_bytes(ImageFormat::Png, png.into_inner()));
        let size = |limit, cx: &mut TestAppContext| {
            let picture = cx.update(|cx| Picture::new(image.clone(), limit, cx));
            cx.run_until_parked();
            picture.read_with(cx, |picture, _| {
                let decoded = picture.decoded.as_ref().unwrap().as_ref().unwrap();
                let size = decoded.size(0);
                (size.width.0, size.height.0)
            })
        };
        assert_eq!(size(Some(THUMBNAIL), cx), (256, 128));
        assert_eq!(size(None, cx), (1024, 512));
    }
}
