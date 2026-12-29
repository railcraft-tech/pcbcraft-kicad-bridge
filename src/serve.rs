//! The conversation with the program that started the bridge.

use std::io::{self, BufRead, Write};

use anyhow::{bail, Result};
use serde::Serialize;
use serde_json::{json, Value};

use crate::board::KicadApi;
use crate::open_board::LiveBoard;
use crate::open_schematic::LiveSchematic;
use crate::wire::Request;

/// What the requests are about.
#[derive(Default)]
enum Open {
    #[default]
    Nothing,
    Board(LiveBoard),
    Schematic(LiveSchematic),
}

/// Answers every request until there are no more.
pub fn serve(requests: impl BufRead, mut answers: impl Write) -> io::Result<()> {
    let mut open = Open::default();
    for line in requests.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let answer = match answer(&mut open, &line) {
            Ok(value) => json!({ "ok": value }),
            Err(err) => json!({ "error": format!("{err:#}") }),
        };
        serde_json::to_writer(&mut answers, &answer)?;
        answers.write_all(b"\n")?;
        answers.flush()?;
    }
    Ok(())
}

fn answer(open: &mut Open, line: &str) -> Result<Value> {
    let request: Request = serde_json::from_str(line)?;
    match (request, &mut *open) {
        (Request::Version {}, _) => json(env!("CARGO_PKG_VERSION")),
        (Request::Running { kicads }, _) => json(KicadApi::at(kicads).running()),
        (Request::OpenBoard { kicads, path }, _) => {
            // The old one is gone also when the new one is not open.
            *open = Open::Nothing;
            *open = Open::Board(KicadApi::at(kicads).open(&path)?);
            json(true)
        }
        (Request::OpenSchematic { kicads, path }, _) => {
            *open = Open::Nothing;
            let found = KicadApi::at(kicads).schematic(&path);
            let is_open = found.is_some();
            if let Some(schematic) = found {
                *open = Open::Schematic(schematic);
            }
            json(is_open)
        }

        (Request::Cli {}, Open::Board(board)) => json(board.cli()),
        (Request::Cli {}, Open::Schematic(schematic)) => json(schematic.cli()),

        (Request::Text {}, Open::Board(board)) => json(board.text()?),
        (Request::Nets {}, Open::Board(board)) => json(board.nets()?),
        (Request::Copper {}, Open::Board(board)) => json(board.copper()?),
        (Request::Parts {}, Open::Board(board)) => json(board.parts()?),
        (Request::Originals { ids }, Open::Board(board)) => json(board.originals(&ids)?),
        (Request::Altered { originals }, Open::Board(board)) => json(board.altered(&originals)?),
        (Request::Change { name, edits }, Open::Board(board)) => json(board.change(&name, &edits)?),
        (Request::Undo {}, Open::Board(board)) => json(board.undo()?),
        (Request::RefillZones {}, Open::Board(board)) => json(board.refill_zones()?),
        (Request::Save {}, Open::Board(board)) => json(board.save()?),

        (Request::Problem {}, Open::Schematic(schematic)) => json(schematic.problem()),
        (Request::Reload { changed }, Open::Schematic(schematic)) => {
            json(schematic.reload(&changed)?)
        }

        (_, Open::Nothing) => bail!("nothing is open, ask for open_board or open_schematic first"),
        (_, Open::Board(_)) => bail!("this is not a request about a board"),
        (_, Open::Schematic(_)) => bail!("this is not a request about a schematic"),
    }
}

fn json(value: impl Serialize) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(requests: &str) -> Vec<Value> {
        let mut answers = Vec::new();
        serve(requests.as_bytes(), &mut answers).unwrap();
        let answers = String::from_utf8(answers).unwrap();
        let lines = answers.lines();
        lines
            .map(|one| serde_json::from_str(one).unwrap())
            .collect()
    }

    #[test]
    fn each_line_is_answered_with_a_line() {
        let answers = ask(concat!(
            r#"{"do":"version"}"#,
            "\n\n",
            r#"{"do":"running","kicads":{"sockets":["/nowhere/api.sock"]}}"#,
            "\n"
        ));
        assert_eq!(
            answers,
            [json!({"ok": env!("CARGO_PKG_VERSION")}), json!({"ok": []})]
        );
    }

    #[test]
    fn what_makes_no_sense_is_an_error_and_not_the_end() {
        let answers = ask(concat!(
            "what?\n",
            r#"{"do":"fly"}"#,
            "\n",
            r#"{"do":"save","twice":true}"#,
            "\n",
            r#"{"do":"save"}"#,
            "\n",
            r#"{"do":"open_board","kicads":{"sockets":[]},"path":"/b.kicad_pcb"}"#,
            "\n",
            r#"{"do":"open_schematic","kicads":{"sockets":[]},"path":"/b.kicad_sch"}"#,
            "\n",
            r#"{"do":"version"}"#,
        ));
        for (answer, words) in answers.iter().zip([
            "expected",
            "unknown variant",
            "unknown field",
            "nothing is open",
            "not open in KiCad",
        ]) {
            let error = answer["error"].as_str().unwrap();
            assert!(error.contains(words), "{words}: {error}");
        }
        assert_eq!(answers[5], json!({"ok": false}));
        assert!(answers[6]["ok"].is_string());
    }

    #[test]
    fn the_requests_in_the_readme_are_understood() {
        let blocks = include_str!("../README.md").split("```jsonl\n").skip(1);
        let lines = blocks.flat_map(|block| block.split("```").next().unwrap().lines());
        let mut count = 0;
        for line in lines {
            serde_json::from_str::<Request>(line).unwrap_or_else(|err| panic!("{err}: {line}"));
            count += 1;
        }
        assert_eq!(count, 20, "every example is read");
    }
}
