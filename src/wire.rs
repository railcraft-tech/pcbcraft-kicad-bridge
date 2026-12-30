//! What goes over stdin and stdout. A change here is a change for every client,
//! so it needs a new version and a new line in `README.md`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Where KiCad listens.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kicads {
    pub sockets: Vec<PathBuf>,
    /// What KiCad hands to the plugins it starts, for the first socket.
    #[serde(default)]
    pub token: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Version {},
    /// Every KiCad that listens, also one that does not answer.
    Running {
        kicads: Kicads,
    },
    /// The requests after it are about this board. Its path has no links.
    OpenBoard {
        kicads: Kicads,
        path: PathBuf,
    },
    /// The requests after it are about this schematic, named by its main sheet.
    /// The answer is false when no KiCad has it that can read it again.
    OpenSchematic {
        kicads: Kicads,
        path: PathBuf,
    },
    /// The `kicad-cli` that belongs to the KiCad.
    Cli {},

    Text {},
    Nets {},
    Copper {},
    Parts {},
    Originals {
        ids: Vec<String>,
    },
    Altered {
        originals: Vec<Original>,
    },
    Change {
        name: String,
        edits: Vec<Edit>,
    },
    Undo {},
    RefillZones {},
    Save {},

    /// Why the sheets must not be written now, or null.
    Problem {},
    Reload {
        changed: Vec<ChangedPage>,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Add {
        copper: Copper,
        /// A via that keeps its net whatever it touches. KiCad calls it a free
        /// via, and makes those that a person places apart from tracks so.
        free: bool,
    },
    /// Delete the item with this id.
    Delete(String),
    Move(Motion),
    /// Add a text, or one straight line, beside the copper.
    Print(Print),
    /// Change how a text looks. One of a footprint is meant as it is before the
    /// footprint moves.
    Restyle(Look),
    /// Put a changed or deleted item back as it was.
    Restore(Original),
}

/// A footprint goes to another place, with everything in it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Motion {
    pub id: String,
    pub at: [i64; 2],
    /// The angle KiCad shows afterwards, in degrees.
    pub rotation: f64,
    /// It goes to the other face of the board.
    pub flip: bool,
}

/// A new text or line on a layer that is no copper.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Print {
    pub id: String,
    pub layer: String,
    pub form: PrintForm,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PrintForm {
    Text {
        words: String,
        /// The middle of its height, at the end that `align` says.
        at: [i64; 2],
        /// In degrees.
        rotation: f64,
        /// Of the letters.
        height: i64,
        width: i64,
        /// KiCad works it out when it is left out.
        stroke: Option<i64>,
        align: Align,
        /// To be read from the back.
        mirrored: bool,
    },
    Line {
        width: i64,
        ends: [[i64; 2]; 2],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    Center,
    Right,
}

/// How the text with this id is to look. What is left out stays as it is.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Look {
    pub id: String,
    pub at: Option<[i64; 2]>,
    /// The angle KiCad shows, in degrees.
    pub rotation: Option<f64>,
    /// Of the letters. Their width goes along.
    pub height: Option<i64>,
    pub stroke: Option<i64>,
    pub hidden: Option<bool>,
}

/// A footprint on an open board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    pub id: String,
    pub reference: String,
    pub locked: bool,
    /// On the back face.
    pub back: bool,
}

/// An item as the editor had it, to compare and to put back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Original {
    pub id: String,
    /// Only the bridge reads this.
    pub data: String,
}

/// One track or via. The lengths are KiCad's nanometres.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Copper {
    /// KiCad's id of it. New copper brings its own.
    pub id: String,
    pub net: String,
    pub form: Form,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Form {
    Track {
        layer: String,
        width: i64,
        ends: [[i64; 2]; 2],
    },
    /// From the front to the back.
    Via {
        at: [i64; 2],
        diameter: i64,
        drill: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundKicad {
    pub socket: PathBuf,
    /// As KiCad prints it, for example `10.0.8`. Empty when it did not answer.
    pub version: String,
    pub documents: Vec<OpenDocument>,
    /// Why it did not answer.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenDocument {
    pub kind: DocumentKind,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentKind {
    Board,
    Schematic,
}

/// What is new or different on a page of a schematic.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangedPage {
    /// The ids of the sheets that lead to it, `/main/child`.
    pub path: String,
    /// The ids of the things.
    pub items: Vec<String>,
}
