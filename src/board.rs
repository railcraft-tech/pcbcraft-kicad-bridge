//! The KiCads that run on this computer, and what is open in them.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::messages::base_commands::{GetVersion, GetVersionResponse};
use crate::messages::base_types::{DocumentSpecifier, DocumentType};
use crate::messages::editor_commands::{GetOpenDocuments, GetOpenDocumentsResponse};
use crate::open_board::LiveBoard;
use crate::open_schematic::LiveSchematic;
use crate::session::{ApiError, Session};
use crate::wire::{DocumentKind, FoundKicad, Kicads, OpenDocument};

/// The KiCads that the client named.
#[derive(Debug)]
pub struct KicadApi {
    kicads: Kicads,
}

impl KicadApi {
    pub fn at(kicads: Kicads) -> Self {
        Self { kicads }
    }

    /// The editor that has the schematic with this main sheet open and can be told
    /// that its files changed. Before KiCad 11 there is none.
    pub fn schematic(&self, main: &Path) -> Option<LiveSchematic> {
        let main = main.canonicalize().ok()?;
        self.kicads.sockets.iter().find_map(|socket| {
            let mut session = self.session(socket).ok()?;
            let version: GetVersionResponse = session.call(&GetVersion::new()).ok()?;
            if version.version.major < 11 {
                return None;
            }
            let open = documents(&mut session, DocumentType::DOCTYPE_SCHEMATIC).ok()?;
            let own = open.into_iter().find(|one| path_of(one) == main)?;
            Some(LiveSchematic::new(session, own))
        })
    }

    fn session(&self, socket: &Path) -> Result<Session, ApiError> {
        let first = self
            .kicads
            .sockets
            .first()
            .is_some_and(|first| first == socket);
        Session::open(socket, if first { &self.kicads.token } else { "" })
    }

    /// Every KiCad that listens, also one that does not answer.
    pub fn running(&self) -> Vec<FoundKicad> {
        self.kicads
            .sockets
            .iter()
            .filter_map(|socket| {
                let state = match self.session(socket).and_then(describe) {
                    // Left behind by a KiCad that was killed.
                    Err(ApiError::Lost(err)) if nobody_listens(&err) => return None,
                    state => state.map_err(|err| err.to_string()),
                };
                Some(match state {
                    Ok((version, documents)) => FoundKicad {
                        socket: socket.clone(),
                        version,
                        documents,
                        problem: None,
                    },
                    Err(problem) => FoundKicad {
                        socket: socket.clone(),
                        version: String::new(),
                        documents: Vec::new(),
                        problem: Some(problem),
                    },
                })
            })
            .collect()
    }

    /// `board` has its links resolved.
    pub fn open(&self, board: &Path) -> Result<LiveBoard> {
        for socket in &self.kicads.sockets {
            let Ok(mut session) = self.session(socket) else {
                continue;
            };
            let open = documents(&mut session, DocumentType::DOCTYPE_PCB)?;
            if let Some(document) = open.into_iter().find(|one| path_of(one) == board) {
                return Ok(LiveBoard { session, document });
            }
        }
        bail!("{} is not open in KiCad", board.display())
    }
}

fn nobody_listens(err: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    matches!(err.kind(), ConnectionRefused | NotFound)
}

fn describe(mut session: Session) -> Result<(String, Vec<OpenDocument>), ApiError> {
    let version: GetVersionResponse = session.call(&GetVersion::new())?;
    let mut open = Vec::new();
    for (kind, asked) in [
        (DocumentKind::Board, DocumentType::DOCTYPE_PCB),
        (DocumentKind::Schematic, DocumentType::DOCTYPE_SCHEMATIC),
    ] {
        open.extend(
            documents(&mut session, asked)?
                .iter()
                .map(|one| OpenDocument {
                    kind,
                    path: path_of(one),
                }),
        );
    }
    Ok((version.version.full_version.clone(), open))
}

/// None when no editor for this kind of document is open.
pub(crate) fn documents(
    session: &mut Session,
    kind: DocumentType,
) -> Result<Vec<DocumentSpecifier>, ApiError> {
    let mut ask = GetOpenDocuments::new();
    ask.type_ = kind.into();
    match session.call::<GetOpenDocumentsResponse>(&ask) {
        Ok(answer) => Ok(answer.documents),
        Err(err) if err.unhandled() => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

/// The file of a document, with links resolved so that it can be compared.
fn path_of(document: &DocumentSpecifier) -> PathBuf {
    let mut file = document.board_filename().to_string();
    if document.has_sheet_path() {
        // KiCad 11 names the page of a schematic in the place of its file.
        file = format!("{}.kicad_sch", document.project.name);
    }
    let path = Path::new(&document.project.path).join(file);
    path.canonicalize().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::fake::{answer, serve, socket_path, Answer};
    use crate::messages::editor_commands::{SaveDocumentToString, SavedDocumentResponse};
    use crate::messages::envelope::{ApiRequest, ApiStatusCode};

    /// pcbnew 10 with one board: it knows nothing about schematics.
    fn pcbnew(request: &ApiRequest) -> Answer {
        let message = &request.message;
        if message.is::<GetVersion>() {
            let mut version = GetVersionResponse::new();
            version.version.mut_or_insert_default().full_version = "10.0.8".into();
            return answer(&version);
        }
        if let Some(ask) = message.unpack::<GetOpenDocuments>().unwrap() {
            if ask.type_ != DocumentType::DOCTYPE_PCB.into() {
                return Err((ApiStatusCode::AS_UNHANDLED, "no handler available"));
            }
            let mut open = GetOpenDocumentsResponse::new();
            let mut document = DocumentSpecifier::new();
            document.type_ = DocumentType::DOCTYPE_PCB.into();
            document.set_board_filename("radio.kicad_pcb".into());
            document.project.mut_or_insert_default().path = "/boards/radio".into();
            open.documents.push(document);
            return answer(&open);
        }
        let ask = message.unpack::<SaveDocumentToString>();
        let ask = ask.unwrap().unwrap();
        assert_eq!(ask.document.board_filename(), "radio.kicad_pcb");
        assert_eq!(
            request.header.kicad_token, "token",
            "learned from the first answer"
        );
        let mut text = SavedDocumentResponse::new();
        text.contents = "(kicad_pcb)".into();
        answer(&text)
    }

    fn at(sockets: Vec<PathBuf>) -> KicadApi {
        KicadApi::at(Kicads {
            sockets,
            token: String::new(),
        })
    }

    #[test]
    fn a_running_kicad_says_its_version_and_what_is_open() {
        let stale = socket_path();
        drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
        let api = at(vec![stale, serve(pcbnew)]);
        let found = api.running();
        assert_eq!(found.len(), 1, "a socket nobody listens on is not a KiCad");
        assert_eq!(found[0].version, "10.0.8");
        assert_eq!(
            found[0].documents,
            [OpenDocument {
                kind: DocumentKind::Board,
                path: "/boards/radio/radio.kicad_pcb".into()
            }]
        );
        let board = Path::new("/boards/radio/radio.kicad_pcb");
        assert_eq!(api.open(board).unwrap().text().unwrap(), "(kicad_pcb)");
        let other = api.open(Path::new("/boards/tv.kicad_pcb")).err().unwrap();
        assert!(other.to_string().contains("not open in KiCad"));
    }

    #[test]
    fn a_busy_kicad_is_asked_again_and_a_refusal_is_reported() {
        let asked = AtomicU32::new(0);
        let busy = serve(move |request| {
            if asked.fetch_add(1, Ordering::Relaxed) < 2 {
                return Err((ApiStatusCode::AS_BUSY, ""));
            }
            pcbnew(request)
        });
        assert_eq!(at(vec![busy]).running()[0].version, "10.0.8");
        let refusing = serve(|_| Err((ApiStatusCode::AS_TOKEN_MISMATCH, "wrong token")));
        let found = at(vec![refusing]).running();
        let problem = found[0].problem.as_deref().unwrap();
        assert!(problem.contains("wrong token"), "{problem}");
    }
}
