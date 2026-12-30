//! The small charts that omo draws of what a background job prints.

use serde_json::Value;

/// How one job is doing. The engine formats all numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    /// The id of the command or subagent.
    pub id: String,
    /// The number to glance at.
    pub headline: String,
    /// The current step, or the latest line of output.
    pub stage: String,
    pub blocks: Vec<Block>,
}

/// Sizes go from 0 to 1.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// A number over time, and its latest value.
    Spark(String, Vec<f32>, String),
    /// A bar with its label and value for each of several things.
    Bars(String, Vec<(String, f32, String)>),
    /// Labels and values.
    Stats(Vec<(String, String)>),
    /// The state of each of several things.
    Grid(String, Vec<(String, Tone)>),
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Good,
    Bad,
    Warning,
    Neutral,
}

/// Reads the engine's report about all jobs of a thread. None if this version of
/// Vellkite doesn't know its format.
pub fn widgets(data: &Value) -> Option<Vec<Widget>> {
    if data["v"] != 1 {
        return None;
    }
    let jobs = data["jobs"].as_array().into_iter().flatten();
    Some(jobs.filter_map(widget).collect())
}

fn widget(job: &Value) -> Option<Widget> {
    let view = job.get("view")?;
    let headline = &view["headline"];
    let blocks = view["blocks"].as_array().into_iter().flatten();
    Some(Widget {
        id: text(&job["id"]),
        headline: format!("{} {}", valued(headline), text(&headline["label"]))
            .trim()
            .into(),
        stage: text(&view["stage"]),
        blocks: blocks.filter_map(block).collect(),
    })
}

fn block(block: &Value) -> Option<Block> {
    let label = text(&block["label"]);
    let list = |key: &str| block[key].as_array().into_iter().flatten();
    Some(match block["kind"].as_str()? {
        "spark" => {
            let min = block["min"].as_f64().unwrap_or_default();
            let max = block["max"].as_f64().unwrap_or(1.);
            let values = list("values").filter_map(Value::as_f64);
            let values = values.map(|value| part(value - min, max - min));
            Block::Spark(label, values.collect(), text(&block["last"]))
        }
        "bars" => {
            let max = block["max"].as_f64().unwrap_or(1.);
            let bars = list("items").map(|item| {
                let value = item["value"].as_f64().unwrap_or_default();
                (text(&item["key"]), part(value, max), text(&item["text"]))
            });
            Block::Bars(label, bars.collect())
        }
        "meter" => {
            let value = part(block["value"].as_f64().unwrap_or_default(), 1.);
            Block::Bars(String::new(), vec![(label, value, text(&block["text"]))])
        }
        "stat" => {
            let items = list("items").map(|item| (text(&item["label"]), valued(item)));
            Block::Stats(items.collect())
        }
        "grid" => {
            let cells = list("cells").map(|cell| {
                let tone = match cell["tone"].as_str() {
                    Some("success") => Tone::Good,
                    Some("error") => Tone::Bad,
                    Some("warning" | "pending") => Tone::Warning,
                    _ => Tone::Neutral,
                };
                let name = format!("{} {}", text(&cell["key"]), text(&cell["text"]));
                (name.trim().to_string(), tone)
            });
            Block::Grid(label, cells.collect())
        }
        "text" => Block::Text(text(&block["text"])),
        _ => return None,
    })
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().into()
}

/// A formatted number with its trend.
fn valued(value: &Value) -> String {
    let parts = [&value["text"], &value["trend"]["text"]];
    let parts: Vec<_> = parts.iter().filter_map(|part| part.as_str()).collect();
    parts.join(" ")
}

fn part(value: f64, of: f64) -> f32 {
    if of > 0. {
        (value / of).clamp(0., 1.) as f32
    } else {
        0.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_charts_of_a_job() {
        let view = json!({"title": "render",
            "headline": {"text": "25 fps", "label": "now", "trend": {"text": "▲ 8.7%", "tone": "success"}},
            "stage": "frame 104",
            "blocks": [
                {"kind": "meter", "label": "frames", "value": 0.5, "text": "450/900"},
                {"kind": "spark", "label": "fps", "values": [20, 25, 30], "min": 20, "max": 30, "last": "30 fps"},
                {"kind": "stat", "items": [{"label": "best", "text": "28"}]},
                {"kind": "grid", "label": "scenes", "cells": [{"key": "1", "tone": "success", "text": "21"}]},
                {"kind": "hologram"}]});
        let job = json!({"id": "bash_1", "kind": "bash", "state": "live", "view": view});
        let skipped = json!({"id": "bash_2", "kind": "bash", "state": "skipped"});
        let read = widgets(&json!({"v": 1, "jobs": [job, skipped]})).unwrap();
        assert_eq!(
            read,
            [Widget {
                id: "bash_1".into(),
                headline: "25 fps ▲ 8.7% now".into(),
                stage: "frame 104".into(),
                blocks: vec![
                    Block::Bars(
                        String::new(),
                        vec![("frames".into(), 0.5, "450/900".into())]
                    ),
                    Block::Spark("fps".into(), vec![0., 0.5, 1.], "30 fps".into()),
                    Block::Stats(vec![("best".into(), "28".into())]),
                    Block::Grid("scenes".into(), vec![("1 21".into(), Tone::Good)]),
                ],
            }]
        );
        assert!(widgets(&json!({"v": 2, "jobs": []})).is_none());
    }
}
