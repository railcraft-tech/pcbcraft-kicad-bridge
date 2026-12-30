//! One board that is open in KiCad.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use base64::prelude::{Engine, BASE64_STANDARD};
use protobuf::well_known_types::any::Any;
use protobuf::well_known_types::empty::Empty;
use protobuf::{Message, MessageField, MessageFull};

use crate::copper::{copper_of, id_of, item_of};
use crate::footprint::{look_on_other_face, moved, part_of};
use crate::messages::base_commands::Ping;
use crate::messages::base_types::{DocumentSpecifier, ItemHeader, KIID};
use crate::messages::board_commands::{
    FlipItems, FlipItemsResponse, GetNets, NetsResponse, RefillZones,
};
use crate::messages::board_types::{
    Arc as TrackArc, BoardGraphicShape, BoardText, BoardTextBox, FootprintInstance, Track, Via,
};
use crate::messages::editor_commands::{
    BeginCommit, BeginCommitResponse, CommitAction, CreateItems, CreateItemsResponse, DeleteItems,
    DeleteItemsResponse, EndCommit, EndCommitResponse, GetItems, GetItemsById, GetItemsResponse,
    ItemDeletionStatus, ItemStatus, ItemStatusCode, RunAction, RunActionResponse, RunActionStatus,
    SaveDocumentToString, SavedDocumentResponse, UpdateItems, UpdateItemsResponse,
};
use crate::messages::enums::KiCadObjectType;
use crate::messages::envelope::ApiStatusCode;
use crate::messages::project_commands::SaveDocument;
use crate::print::{self, restyled};
use crate::session::{ApiError, Session};
use crate::wire::{Copper, Edit, Look, Original, Part};

/// Writing a large board as text or ending a large commit takes KiCad under a
/// second when it is idle.
const WORK_WAIT: Duration = Duration::from_secs(60);
/// Zones took 8 seconds on a board with 2300 tracks and vias.
const FILL_WAIT: Duration = Duration::from_secs(600);

/// Holds one connection, because a commit belongs to the client that began it.
pub(crate) struct LiveBoard {
    pub session: Session,
    pub document: DocumentSpecifier,
}

impl LiveBoard {
    pub fn cli(&mut self) -> Option<PathBuf> {
        self.session.cli()
    }

    pub fn text(&mut self) -> Result<String> {
        let mut ask = SaveDocumentToString::new();
        ask.document = Some(self.document.clone()).into();
        let answer: SavedDocumentResponse = self.session.call_within(&ask, WORK_WAIT)?;
        Ok(answer.contents)
    }

    pub fn nets(&mut self) -> Result<Vec<String>> {
        let mut ask = GetNets::new();
        ask.board = Some(self.document.clone()).into();
        let answer: NetsResponse = self.session.call(&ask)?;
        Ok(answer.nets.into_iter().map(|net| net.name).collect())
    }

    pub fn copper(&mut self) -> Result<Vec<Copper>> {
        let kinds = [KiCadObjectType::KOT_PCB_TRACE, KiCadObjectType::KOT_PCB_VIA];
        let items = self.items(&kinds)?;
        Ok(items.iter().filter_map(copper_of).collect())
    }

    pub fn parts(&mut self) -> Result<Vec<Part>> {
        let items = self.items(&[KiCadObjectType::KOT_PCB_FOOTPRINT])?;
        Ok(items.iter().filter_map(part_of).collect())
    }

    pub fn originals(&mut self, ids: &[String]) -> Result<Vec<Original>> {
        self.items_with(ids)?
            .iter()
            .map(|item| {
                Ok(Original {
                    id: id_in(item).context("KiCad sent a kind of item that is not known")?,
                    data: BASE64_STANDARD.encode(item.write_to_bytes()?),
                })
            })
            .collect()
    }

    pub fn altered(&mut self, originals: &[Original]) -> Result<Vec<String>> {
        let ids: Vec<String> = originals.iter().map(|one| one.id.clone()).collect();
        let now = self.items_with(&ids)?;
        let mut altered = Vec::new();
        for original in originals {
            let item = item_from(original)?;
            if !now.iter().any(|other| same(&item, other)) {
                altered.push(original.id.clone());
            }
        }
        Ok(altered)
    }

    pub fn change(&mut self, name: &str, edits: &[Edit]) -> Result<()> {
        // First, because KiCad gives the fields of a footprint new ids when it
        // takes back that it was turned over.
        let homes = self.with_texts(edits)?;
        let turned = self.turned_over(edits)?;
        let changed = with_new_looks(edits, &homes, turned)?;
        self.commit(name, CommitAction::CMA_COMMIT, |board| {
            board.make(edits, changed)
        })
    }

    pub fn undo(&mut self) -> Result<()> {
        let mut ask = RunAction::new();
        ask.action = "common.Interactive.undo".into();
        let answer: RunActionResponse = self.session.call_within(&ask, WORK_WAIT)?;
        ensure!(
            answer.status == RunActionStatus::RAS_OK.into(),
            "KiCad did not undo the change"
        );
        Ok(())
    }

    pub fn refill_zones(&mut self) -> Result<()> {
        let mut ask = RefillZones::new();
        ask.board = Some(self.document.clone()).into();
        self.session.call::<Empty>(&ask)?;
        // KiCad answers before it starts, and answers nothing else until the
        // zones are filled.
        self.session.call_within::<Empty>(&Ping::new(), FILL_WAIT)?;
        Ok(())
    }

    pub fn save(&mut self) -> Result<()> {
        let mut ask = SaveDocument::new();
        ask.document = Some(self.document.clone()).into();
        self.session.call_within::<Empty>(&ask, WORK_WAIT)?;
        Ok(())
    }
}

impl LiveBoard {
    fn header(&self) -> MessageField<ItemHeader> {
        let mut header = ItemHeader::new();
        header.document = Some(self.document.clone()).into();
        Some(header).into()
    }

    fn items(&mut self, kinds: &[KiCadObjectType]) -> Result<Vec<Any>> {
        let mut ask = GetItems::new();
        ask.header = self.header();
        ask.types = kinds.iter().map(|kind| (*kind).into()).collect();
        let answer: GetItemsResponse = self.session.call_within(&ask, WORK_WAIT)?;
        Ok(answer.items)
    }

    fn items_with(&mut self, ids: &[String]) -> Result<Vec<Any>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut ask = GetItemsById::new();
        ask.header = self.header();
        ask.items = ids.iter().map(|id| id_of(id)).collect();
        match self.session.call_within(&ask, WORK_WAIT) {
            Ok(GetItemsResponse { items, .. }) => Ok(items),
            // Its answer when it has none of them.
            Err(ApiError::Refused {
                code: ApiStatusCode::AS_BAD_REQUEST,
                ..
            }) => Ok(Vec::new()),
            Err(err) => Err(err.into()),
        }
    }

    /// Do `work` in a commit and end that with `action`. It is dropped when
    /// the work fails.
    fn commit<T>(
        &mut self,
        name: &str,
        action: CommitAction,
        work: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let mut begin = BeginCommit::new();
        begin.header = self.header();
        let begun: BeginCommitResponse = self.session.call(&begin)?;
        let done = work(self);

        let mut end = EndCommit::new();
        end.id = begun.id;
        end.header = self.header();
        end.message = name.into();
        end.action = match done {
            Ok(_) => action.into(),
            Err(_) => CommitAction::CMA_DROP.into(),
        };
        let ended = self
            .session
            .call_within::<EndCommitResponse>(&end, WORK_WAIT);
        let done = done?;
        ended?;
        Ok(done)
    }

    /// Everything that can have a text which is to look different.
    fn with_texts(&mut self, edits: &[Edit]) -> Result<Vec<Any>> {
        let ids: Vec<String> = looks(edits).map(|look| look.id.clone()).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        // The footprints come first, because KiCad can name one of their texts
        // alone as well.
        let mut items = self.items(&[KiCadObjectType::KOT_PCB_FOOTPRINT])?;
        items.extend(self.items_with(&ids)?);
        Ok(items)
    }

    /// The footprints that go to the other face, as KiCad turns them over.
    ///
    /// KiCad's undo breaks when one commit turns a footprint over and changes
    /// it as well. So this commit is dropped, and the footprints go into the
    /// real one as KiCad answered here.
    fn turned_over(&mut self, edits: &[Edit]) -> Result<Vec<Any>> {
        let mut flip = FlipItems::new();
        for edit in edits {
            if let Edit::Move(motion) = edit {
                flip.items.extend(motion.flip.then(|| id_of(&motion.id)));
            }
        }
        if flip.items.is_empty() {
            return Ok(Vec::new());
        }
        flip.header = self.header();
        self.commit("", CommitAction::CMA_DROP, |board| {
            let answer: FlipItemsResponse = board.session.call_within(&flip, WORK_WAIT)?;
            let results = answer.flipped_items.iter().map(|one| &*one.status);
            accepted(flip.items.len(), results)?;
            let items = answer.flipped_items.into_iter();
            Ok(items.filter_map(|one| one.item.into_option()).collect())
        })
    }

    /// Put the edits into the commit that was begun. KiCad answers for each
    /// one apart, and one that it refuses spoils all. `changed` has the items
    /// that are not to be as KiCad has them.
    fn make(&mut self, edits: &[Edit], mut changed: BTreeMap<String, Any>) -> Result<()> {
        let mut create = CreateItems::new();
        let mut update = Vec::new();
        let mut delete = DeleteItems::new();
        let restored = edits.iter().filter_map(|edit| match edit {
            Edit::Restore(original) => Some(original.id.clone()),
            _ => None,
        });
        let there = self.items_with(&restored.collect::<Vec<_>>())?;
        for edit in edits {
            match edit {
                Edit::Add { copper, free } => create.items.push(item_of(copper, *free)?),
                Edit::Print(new) => create.items.push(print::item_of(new)?),
                Edit::Delete(id) => delete.item_ids.push(id_of(id)),
                // It is in `changed`.
                Edit::Restyle(_) => {}
                Edit::Move(motion) => {
                    let part = match changed.remove(&motion.id) {
                        Some(part) => Some(part),
                        None => self.items_with(std::slice::from_ref(&motion.id))?.pop(),
                    };
                    let part = part.context("KiCad does not have the footprint")?;
                    update.push(moved(&part, motion.at, motion.rotation)?);
                }
                Edit::Restore(original) => {
                    let item = item_from(original)?;
                    // A changed text is still there, deleted copper is not. A
                    // footprint is never deleted here.
                    let is_there = |id| there.iter().any(|one| id_in(one).as_ref() == Some(id));
                    if item.is::<FootprintInstance>() || is_there(&original.id) {
                        update.push(item);
                    } else {
                        create.items.push(item);
                    }
                }
            }
        }
        update.extend(changed.into_values());
        self.update(update)?;
        if !create.items.is_empty() {
            create.header = self.header();
            let answer: CreateItemsResponse = self.session.call_within(&create, WORK_WAIT)?;
            let results = answer.created_items.iter().map(|one| &*one.status);
            accepted(create.items.len(), results)?;
        }
        if !delete.item_ids.is_empty() {
            delete.header = self.header();
            let answer: DeleteItemsResponse = self.session.call_within(&delete, WORK_WAIT)?;
            let gone = answer
                .deleted_items
                .iter()
                .filter(|one| one.status == ItemDeletionStatus::IDS_OK.into());
            ensure!(
                gone.count() == delete.item_ids.len(),
                "KiCad does not have every item that was to be deleted"
            );
        }
        Ok(())
    }

    fn update(&mut self, items: Vec<Any>) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut update = UpdateItems::new();
        update.header = self.header();
        update.items = items;
        let answer: UpdateItemsResponse = self.session.call_within(&update, WORK_WAIT)?;
        let results = answer.updated_items.iter().map(|one| &*one.status);
        accepted(update.items.len(), results)
    }
}

fn looks(edits: &[Edit]) -> impl Iterator<Item = &Look> {
    edits.iter().filter_map(|edit| match edit {
        Edit::Restyle(look) => Some(look),
        _ => None,
    })
}

/// The footprints that were turned over, and every other item whose text is to
/// look different, all with those looks. By their ids.
///
/// KiCad does not turn over what the same commit has changed before, so a text
/// gets its look afterwards.
fn with_new_looks(
    edits: &[Edit],
    homes: &[Any],
    turned: Vec<Any>,
) -> Result<BTreeMap<String, Any>> {
    let turned = turned.into_iter();
    let turned: BTreeMap<String, Any> = turned
        .filter_map(|item| Some((id_in(&item)?, item)))
        .collect();
    let mut changed = turned.clone();
    for look in looks(edits) {
        let mut own = homes.iter().filter_map(|home| {
            let new = restyled(home, look).transpose()?;
            Some((home, new))
        });
        let (home, new) = own
            .next()
            .with_context(|| format!("KiCad has no text with the id {}", look.id))?;
        let id = id_in(home).context("KiCad sent a text without an id")?;
        let new = match (turned.get(&id), changed.get(&id)) {
            (Some(over), Some(now)) => restyled(now, &look_on_other_face(look, home, over)?)?,
            (None, Some(now)) => restyled(now, look)?,
            _ => Some(new?),
        };
        changed.insert(id, new.context("KiCad lost a text of a footprint")?);
    }
    Ok(changed)
}

/// The id of a footprint, a track, a via, a text, or a line.
fn id_in(item: &Any) -> Option<String> {
    id_of_a(item, |part: &FootprintInstance| &part.id)
        .or_else(|| id_of_a(item, |track: &Track| &track.id))
        .or_else(|| id_of_a(item, |arc: &TrackArc| &arc.id))
        .or_else(|| id_of_a(item, |via: &Via| &via.id))
        .or_else(|| id_of_a(item, |text: &BoardText| &text.id))
        .or_else(|| id_of_a(item, |text: &BoardTextBox| &text.id))
        .or_else(|| id_of_a(item, |line: &BoardGraphicShape| &line.id))
}

fn id_of_a<M: MessageFull>(item: &Any, id: impl Fn(&M) -> &KIID) -> Option<String> {
    let message: M = item.unpack().ok()??;
    Some(id(&message).value.clone())
}

fn item_from(original: &Original) -> Result<Any> {
    let bytes = BASE64_STANDARD
        .decode(&original.data)
        .context("the record of the change is damaged")?;
    Ok(Any::parse_from_bytes(&bytes)?)
}

/// The bytes of one footprint can differ from one answer to the next: KiCad
/// writes the fields of its variants in any order.
fn same(one: &Any, other: &Any) -> bool {
    one.type_url == other.type_url
        && (one.value == other.value
            || one
                .unpack::<FootprintInstance>()
                .is_ok_and(|part| part.is_some() && other.unpack().is_ok_and(|same| same == part)))
}

fn accepted<'a>(sent: usize, results: impl Iterator<Item = &'a ItemStatus>) -> Result<()> {
    let mut answered = 0;
    for status in results {
        ensure!(
            status.code == ItemStatusCode::ISC_OK.into(),
            "KiCad refused an item: {} ({:?})",
            status.error_message,
            status.code.enum_value_or_default()
        );
        answered += 1;
    }
    ensure!(
        answered == sent,
        "KiCad answered for {answered} of {sent} items"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use protobuf::well_known_types::any::Any;

    use super::*;
    use crate::board::KicadApi;
    use crate::fake::{answer, serve, Answer};
    use crate::messages::base_types::DocumentType;
    use crate::messages::board_commands::ItemFlipResult;
    use crate::messages::board_types::{BoardLayer, Net};
    use crate::messages::editor_commands::{
        GetOpenDocuments, GetOpenDocumentsResponse, ItemCreationResult, ItemDeletionResult,
        ItemUpdateResult,
    };
    use crate::messages::envelope::{ApiRequest, ApiStatusCode};
    use crate::wire::{Align, Form, Kicads, Motion, Print, PrintForm};

    /// As much of pcbnew as changes need: items appear when a commit ends.
    #[derive(Default)]
    struct Pcbnew {
        items: Vec<Any>,
        /// The items before the last commit.
        before: Vec<Any>,
        /// What the open commit adds and deletes.
        staged: (Vec<Any>, Vec<String>),
        /// What it was asked for, in order.
        log: Vec<String>,
    }

    impl Pcbnew {
        fn reply(&mut self, request: &ApiRequest) -> Answer {
            let message = &request.message;
            if message.is::<GetOpenDocuments>() {
                let mut document = DocumentSpecifier::new();
                document.type_ = DocumentType::DOCTYPE_PCB.into();
                document.set_board_filename("radio.kicad_pcb".into());
                document.project.mut_or_insert_default().path = "/boards".into();
                let mut open = GetOpenDocumentsResponse::new();
                open.documents = vec![document];
                return answer(&open);
            }
            if message.is::<GetNets>() {
                let mut nets = NetsResponse::new();
                for name in ["", "GND"] {
                    let mut net = Net::new();
                    net.name = name.into();
                    nets.nets.push(net);
                }
                return answer(&nets);
            }
            if message.is::<GetItems>() {
                let mut items = GetItemsResponse::new();
                items.items.clone_from(&self.items);
                return answer(&items);
            }
            if let Some(ask) = message.unpack::<GetItemsById>().unwrap() {
                let mut items = GetItemsResponse::new();
                items.items.clone_from(&self.items);
                items
                    .items
                    .retain(|one| ask.items.contains(&id_of(&known(one))));
                if items.items.is_empty() {
                    return Err((ApiStatusCode::AS_BAD_REQUEST, "none were found"));
                }
                return answer(&items);
            }
            if let Some(ask) = message.unpack::<RunAction>().unwrap() {
                self.log.push(ask.action);
                self.items = std::mem::take(&mut self.before);
                let mut done = RunActionResponse::new();
                done.status = RunActionStatus::RAS_OK.into();
                return answer(&done);
            }
            if let Some(ask) = message.unpack::<UpdateItems>().unwrap() {
                self.log.push(format!("update {}", ask.items.len()));
                let mut done = UpdateItemsResponse::new();
                for item in ask.items {
                    let mut result = ItemUpdateResult::new();
                    let status = result.status.mut_or_insert_default();
                    status.code = ItemStatusCode::ISC_OK.into();
                    self.staged.1.push(known(&item));
                    self.staged.0.push(item);
                    done.updated_items.push(result);
                }
                return answer(&done);
            }
            if let Some(ask) = message.unpack::<FlipItems>().unwrap() {
                self.log.push(format!("flip {}", ask.items.len()));
                let mut done = FlipItemsResponse::new();
                for id in ask.items {
                    let mut result = ItemFlipResult::new();
                    let status = result.status.mut_or_insert_default();
                    status.code = ItemStatusCode::ISC_NONEXISTENT.into();
                    status.error_message = format!("{} does not exist", id.value);
                    if let Some(item) = self.items.iter().find(|one| known(one) == id.value) {
                        status.code = ItemStatusCode::ISC_OK.into();
                        let mut part = item.unpack::<FootprintInstance>().unwrap().unwrap();
                        part.layer = BoardLayer::BL_B_Cu.into();
                        let turn = part.orientation.mut_or_insert_default();
                        turn.value_degrees = -turn.value_degrees;
                        result.item = Some(Any::pack(&part).unwrap()).into();
                    }
                    done.flipped_items.push(result);
                }
                return answer(&done);
            }
            if message.is::<BeginCommit>() {
                self.log.push("begin".into());
                return answer(&BeginCommitResponse::new());
            }
            if let Some(ask) = message.unpack::<CreateItems>().unwrap() {
                self.log.push(format!("create {}", ask.items.len()));
                let mut made = CreateItemsResponse::new();
                for item in ask.items {
                    let mut result = ItemCreationResult::new();
                    let status = result.status.mut_or_insert_default();
                    status.code = ItemStatusCode::ISC_OK.into();
                    if self.has(&known(&item)) {
                        status.code = ItemStatusCode::ISC_EXISTING.into();
                        status.error_message = "already exists".into();
                    }
                    self.staged.0.push(item);
                    made.created_items.push(result);
                }
                return answer(&made);
            }
            if let Some(ask) = message.unpack::<DeleteItems>().unwrap() {
                self.log.push(format!("delete {}", ask.item_ids.len()));
                let mut gone = DeleteItemsResponse::new();
                for id in ask.item_ids {
                    let mut result = ItemDeletionResult::new();
                    result.status = if self.has(&id.value) {
                        ItemDeletionStatus::IDS_OK.into()
                    } else {
                        ItemDeletionStatus::IDS_NONEXISTENT.into()
                    };
                    gone.deleted_items.push(result);
                    self.staged.1.push(id.value);
                }
                return answer(&gone);
            }
            if let Some(ask) = message.unpack::<EndCommit>().unwrap() {
                let (new, gone) = std::mem::take(&mut self.staged);
                if ask.action == CommitAction::CMA_DROP.into() {
                    self.log.push("drop".into());
                } else {
                    self.log.push(format!("commit {}", ask.message));
                    self.before.clone_from(&self.items);
                    self.items.retain(|one| !gone.contains(&known(one)));
                    self.items.extend(new);
                }
                return answer(&EndCommitResponse::new());
            }
            for (known, name) in [
                (message.is::<RefillZones>(), "refill"),
                (message.is::<Ping>(), "ping"),
                (message.is::<SaveDocument>(), "save"),
            ] {
                if known {
                    self.log.push(name.into());
                    return answer(&Empty::new());
                }
            }
            Err((ApiStatusCode::AS_UNHANDLED, "no handler available"))
        }

        fn has(&self, id: &str) -> bool {
            self.items.iter().any(|one| known(one) == id)
        }
    }

    fn known(item: &Any) -> String {
        id_in(item).unwrap()
    }

    fn open() -> (Arc<Mutex<Pcbnew>>, LiveBoard) {
        let kicad = Arc::new(Mutex::new(Pcbnew::default()));
        let served = Arc::clone(&kicad);
        let socket = serve(move |request| served.lock().unwrap().reply(request));
        let board = Path::new("/boards/radio.kicad_pcb");
        let open = KicadApi::at(Kicads {
            sockets: vec![socket],
            token: String::new(),
        })
        .open(board)
        .unwrap();
        (kicad, open)
    }

    fn track(id: &str, layer: &str) -> Copper {
        Copper {
            id: id.into(),
            net: "GND".into(),
            form: Form::Track {
                layer: layer.into(),
                width: 200_000,
                ends: [[0, 0], [1_000_000, 0]],
            },
        }
    }

    fn added(copper: Copper) -> Edit {
        Edit::Add {
            copper,
            free: false,
        }
    }

    #[test]
    fn every_edit_goes_into_one_commit() {
        let (kicad, mut board) = open();
        let log = || std::mem::take(&mut kicad.lock().unwrap().log);
        assert_eq!(board.nets().unwrap(), ["", "GND"]);
        let new = [track("a", "F.Cu"), track("b", "B.Cu")];
        board
            .change("GND: 2 tracks", &new.clone().map(added))
            .unwrap();
        assert_eq!(log(), ["begin", "create 2", "commit GND: 2 tracks"]);
        assert_eq!(board.copper().unwrap(), new);

        let edits = [Edit::Delete("a".into()), added(track("c", "F.Cu"))];
        board.change("GND", &edits).unwrap();
        assert_eq!(log(), ["begin", "create 1", "delete 1", "commit GND"]);
        let ids: Vec<String> = board
            .copper()
            .unwrap()
            .into_iter()
            .map(|one| one.id)
            .collect();
        assert_eq!(ids, ["b", "c"]);

        board.refill_zones().unwrap();
        board.save().unwrap();
        assert_eq!(log(), ["refill", "ping", "save"], "waits for the zones");
        assert_eq!(board.cli(), None, "KiCad did not say where it is");
    }

    #[test]
    fn one_refused_edit_drops_the_commit() {
        let (kicad, mut board) = open();
        let add = |id: &str, layer: &str| added(track(id, layer));
        board.change("GND", &[add("a", "F.Cu")]).unwrap();
        for (edits, reason) in [
            (vec![add("b", "F.Cu"), add("a", "F.Cu")], "already exists"),
            (vec![add("b", "F.Cu"), Edit::Delete("z".into())], "deleted"),
            (vec![add("b", "In99.Cu")], "In99.Cu"),
        ] {
            let err = board.change("GND", &edits).unwrap_err().to_string();
            assert!(err.contains(reason), "{reason}: {err}");
            assert_eq!(kicad.lock().unwrap().log.last().unwrap(), "drop");
            assert_eq!(board.copper().unwrap(), [track("a", "F.Cu")]);
        }
    }

    /// R1 with the id `r`, on the front.
    fn footprint() -> Any {
        let mut part = FootprintInstance::new();
        part.id = Some(id_of("r")).into();
        part.layer = BoardLayer::BL_F_Cu.into();
        part.orientation.mut_or_insert_default().value_degrees = 30.0;
        let name = part.reference_field.mut_or_insert_default();
        let name = name.text.mut_or_insert_default();
        name.text.mut_or_insert_default().text = "R1".into();
        Any::pack(&part).unwrap()
    }

    #[test]
    fn a_footprint_moves_and_is_put_back() {
        let (kicad, mut board) = open();
        kicad.lock().unwrap().items = vec![footprint()];
        let part = Part {
            id: "r".into(),
            reference: "R1".into(),
            locked: false,
            back: false,
        };
        assert_eq!(board.parts().unwrap(), [part]);

        let ids = ["r".to_string(), "gone".to_string()];
        let home = board.originals(&ids).unwrap();
        assert_eq!(home.len(), 1, "what is not there is left out");
        assert!(board.originals(&ids[1..]).unwrap().is_empty());
        assert!(board.altered(&home).unwrap().is_empty());
        let motion = Motion {
            id: "r".into(),
            at: [5, 6],
            rotation: 90.0,
            flip: false,
        };
        // It can go into one commit with copper.
        let edits = [Edit::Move(motion.clone()), added(track("a", "F.Cu"))];
        board.change("R1", &edits).unwrap();
        let log = std::mem::take(&mut kicad.lock().unwrap().log);
        assert_eq!(log, ["begin", "update 1", "create 1", "commit R1"]);
        assert_eq!(board.altered(&home).unwrap(), ["r"]);
        let there = kicad.lock().unwrap().items[0].unpack::<FootprintInstance>();
        assert_eq!(there.unwrap().unwrap().position.y_nm, 6);

        let edits = [Edit::Delete("a".into()), Edit::Restore(home[0].clone())];
        board.change("Take back: R1", &edits).unwrap();
        assert!(board.altered(&home).unwrap().is_empty());
        assert!(board.copper().unwrap().is_empty());

        board.change("R1", &[Edit::Move(motion.clone())]).unwrap();
        board.undo().unwrap();
        assert!(board.altered(&home).unwrap().is_empty());
        let nobody = Motion {
            id: "gone".into(),
            ..motion
        };
        let err = board.change("R9", &[Edit::Move(nobody)]).unwrap_err();
        assert!(err.to_string().contains("does not have"), "{err}");
        assert_eq!(kicad.lock().unwrap().log.last().unwrap(), "drop");
    }

    #[test]
    fn a_footprint_is_turned_over_in_a_commit_that_is_dropped() {
        let (kicad, mut board) = open();
        kicad.lock().unwrap().items = vec![footprint()];
        let home = board.originals(&["r".to_string()]).unwrap();
        let motion = Motion {
            id: "r".into(),
            at: [5, 6],
            rotation: 90.0,
            flip: true,
        };
        board.change("R1", &[Edit::Move(motion.clone())]).unwrap();
        let log = std::mem::take(&mut kicad.lock().unwrap().log);
        assert_eq!(
            log,
            ["begin", "flip 1", "drop", "begin", "update 1", "commit R1"]
        );
        assert!(board.parts().unwrap()[0].back);
        let there = kicad.lock().unwrap().items[0].unpack::<FootprintInstance>();
        let there = there.unwrap().unwrap();
        assert_eq!(there.orientation.value_degrees, 90.0);
        assert_eq!(there.position.y_nm, 6);
        board
            .change("Take back: R1", &[Edit::Restore(home[0].clone())])
            .unwrap();
        assert!(board.altered(&home).unwrap().is_empty());

        let nobody = Motion {
            id: "gone".into(),
            ..motion
        };
        kicad.lock().unwrap().log.clear();
        let err = board.change("R9", &[Edit::Move(nobody)]).unwrap_err();
        assert!(err.to_string().contains("gone does not exist"), "{err}");
        let log = std::mem::take(&mut kicad.lock().unwrap().log);
        assert_eq!(log, ["begin", "flip 1", "drop"], "nothing was changed");
    }

    fn print(id: &str) -> Edit {
        Edit::Print(Print {
            id: id.into(),
            layer: "F.SilkS".into(),
            form: PrintForm::Text {
                words: "USB".into(),
                at: [1, 2],
                rotation: 0.0,
                height: 1_000_000,
                width: 1_000_000,
                stroke: None,
                align: Align::Center,
                mirrored: false,
            },
        })
    }

    fn placed(id: &str, at: [i64; 2]) -> Edit {
        Edit::Restyle(Look {
            id: id.into(),
            at: Some(at),
            rotation: None,
            height: None,
            stroke: None,
            hidden: None,
        })
    }

    #[test]
    fn a_text_is_added_changed_deleted_and_put_back() {
        let (kicad, mut board) = open();
        let log = || std::mem::take(&mut kicad.lock().unwrap().log);
        board.change("Print", &[print("t")]).unwrap();
        assert_eq!(log(), ["begin", "create 1", "commit Print"]);
        let home = board.originals(&["t".to_string()]).unwrap();
        let back = [Edit::Restore(home[0].clone())];

        // Two changes of one text are one update.
        let edits = [placed("t", [3, 4]), placed("t", [5, 6])];
        board.change("Print", &edits).unwrap();
        assert_eq!(log(), ["begin", "update 1", "commit Print"]);
        assert_eq!(board.altered(&home).unwrap(), ["t"]);
        board.change("Take back", &back).unwrap();
        assert_eq!(log(), ["begin", "update 1", "commit Take back"]);
        assert!(board.altered(&home).unwrap().is_empty());

        board.change("Print", &[Edit::Delete("t".into())]).unwrap();
        assert_eq!(board.altered(&home).unwrap(), ["t"]);
        log();
        board.change("Take back", &back).unwrap();
        assert_eq!(log(), ["begin", "create 1", "commit Take back"]);
        assert!(board.altered(&home).unwrap().is_empty());

        let err = board.change("Print", &[placed("z", [0, 0])]).unwrap_err();
        assert!(err.to_string().contains("no text with the id z"), "{err}");
        assert!(log().is_empty(), "nothing was begun");
    }

    #[test]
    fn a_footprint_and_its_text_change_in_one_update() {
        let (kicad, mut board) = open();
        let mut part: FootprintInstance = footprint().unpack().unwrap().unwrap();
        let text = part.reference_field.mut_or_insert_default();
        text.text.mut_or_insert_default().id = Some(id_of("name")).into();
        kicad.lock().unwrap().items = vec![Any::pack(&part).unwrap()];
        let motion = |flip| {
            Edit::Move(Motion {
                id: "r".into(),
                at: [100, 200],
                rotation: 30.0,
                flip,
            })
        };
        let name_at = |[x, y]: [i64; 2]| {
            let there = kicad.lock().unwrap().items[0].unpack::<FootprintInstance>();
            let there = there.unwrap().unwrap();
            let at = there.reference_field.text.text.position.clone();
            assert_eq!((at.x_nm, at.y_nm), (x, y));
        };
        // The text is named where it is before the footprint moves.
        for edits in [
            [placed("name", [3, 4]), motion(false)],
            [motion(false), placed("name", [3, 4])],
        ] {
            board.change("R1", &edits).unwrap();
            let log = std::mem::take(&mut kicad.lock().unwrap().log);
            assert_eq!(log, ["begin", "update 1", "commit R1"]);
            name_at([103, 204]);
            board.undo().unwrap();
            kicad.lock().unwrap().log.clear();
        }
        let edits = [placed("name", [3, 4]), motion(true)];
        board.change("R1", &edits).unwrap();
        let log = std::mem::take(&mut kicad.lock().unwrap().log);
        assert_eq!(
            log,
            ["begin", "flip 1", "drop", "begin", "update 1", "commit R1"]
        );
    }
}
