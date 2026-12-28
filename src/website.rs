//! The operations for the content of a website, and what they answer.
//!
//! Each operation becomes a [`Change`] for [`Client::write`](crate::Client::write) and
//! [`Client::dry_run`](crate::Client::dry_run). The settings of a block are free JSON, because each website defines its
//! own types. [`Client::content`](crate::Client::content) reads the content. The engine calls this part a draft, so the
//! names can change.
//!
//! ```no_run
//! use honkdb::website::{AddDocument, Added, NewBlock};
//! use honkdb::{Client, WriteOptions};
//! use serde_json::json;
//!
//! # fn add(db: &Client) -> Result<(), Box<dyn std::error::Error>> {
//! let page = NewBlock::new("page")
//!     .settings(json!({ "title": "Bakery" }))
//!     .slot("main", [NewBlock::new("hero").setting("text", "Fresh bread")]);
//! let saved = db.write(&[AddDocument::new("index", page).into()], &WriteOptions::new())?;
//! // `None` means that the page is saved, but the server did not tell its id.
//! for entry in saved.content.iter().flatten() {
//!     println!("document {}", Added::try_from(entry)?.document);
//! }
//! # Ok(())
//! # }
//! ```

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value as AnyJson;

use crate::error::Error;
use crate::request::Change;
use crate::value::{Json, Record, Value};

const NO_OBJECT: &str = "the settings of a block must be a JSON object, nothing was sent";

/// The id of a block, or the name that a new block got in the same write with [`NewBlock::named`].
#[derive(Clone, PartialEq)]
pub struct BlockId(Value);

impl From<i64> for BlockId {
    fn from(id: i64) -> Self {
        BlockId(id.into())
    }
}

impl From<&str> for BlockId {
    fn from(name: &str) -> Self {
        BlockId(name.into())
    }
}

impl From<String> for BlockId {
    fn from(name: String) -> Self {
        BlockId(name.into())
    }
}

/// Hides the name.
impl fmt::Debug for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BlockId")
    }
}

/// Where a block goes.
#[derive(Clone, PartialEq)]
pub struct Place(Record);

impl Place {
    /// The end of a slot of this block.
    pub fn into_slot(block: impl Into<BlockId>, slot: impl Into<String>) -> Self {
        Place(Record::from([("into", block.into().0), ("slot", slot.into().into())]))
    }

    /// Before this block, in the same slot.
    pub fn before(block: impl Into<BlockId>) -> Self {
        Place(Record::from([("before", block.into().0)]))
    }

    /// After this block, in the same slot.
    pub fn after(block: impl Into<BlockId>) -> Self {
        Place(Record::from([("after", block.into().0)]))
    }
}

/// Hides the names.
impl fmt::Debug for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Place")
    }
}

/// A new block with the blocks in its slots.
#[derive(Clone)]
#[must_use]
pub struct NewBlock {
    members: Record,
    settings: Record,
    slots: BTreeMap<String, Vec<Value>>,
    wrong: Option<&'static str>,
}

impl NewBlock {
    /// A block of this type, without values.
    pub fn new(kind: impl Into<String>) -> Self {
        NewBlock {
            members: Record::from([("type", kind.into().into())]),
            settings: Record::new(),
            slots: BTreeMap::new(),
            wrong: None,
        }
    }

    /// Gives the block a name for later operations of the same write, which do not know its id yet.
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.members.insert("as", name.into());
        self
    }

    /// Sets one value.
    pub fn setting(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.settings.insert(name, value);
        self
    }

    /// Sets the values of an object, such as one of `serde_json::json!`. Other values stay. With anything else than an
    /// object, the write is an error and nothing is sent.
    pub fn settings(mut self, values: impl Into<Value>) -> Self {
        match values.into().into_members() {
            Some(values) => self.settings.extend(values),
            None => self.wrong = Some(NO_OBJECT),
        }
        self
    }

    /// Adds blocks at the end of a slot.
    pub fn slot(
        mut self,
        name: impl Into<String>,
        blocks: impl IntoIterator<Item = NewBlock>,
    ) -> Self {
        let slot = self.slots.entry(name.into()).or_default();
        for block in blocks {
            let (block, wrong) = block.into_parts();
            slot.push(block);
            self.wrong = self.wrong.or(wrong);
        }
        self
    }

    fn into_parts(self) -> (Value, Option<&'static str>) {
        let mut block = self.members;
        if !self.settings.is_empty() {
            block.insert("settings", self.settings);
        }
        if !self.slots.is_empty() {
            let slots = self.slots.into_iter();
            block.insert(
                "slots",
                slots.map(|(name, list)| (name, Value::List(list))).collect::<Record>(),
            );
        }
        (block.into(), self.wrong)
    }
}

/// Hides the values.
impl fmt::Debug for NewBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewBlock")
    }
}

/// Makes the types of the operations. Each one is a [`Change`] that has its own methods.
macro_rules! operations {
    ($($(#[$text:meta])* $name:ident),* $(,)?) => {$(
        $(#[$text])*
        #[derive(Clone)]
        #[must_use]
        pub struct $name(Change);

        impl From<$name> for Change {
            fn from(operation: $name) -> Self {
                operation.0
            }
        }

        /// Hides the values.
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(stringify!($name))
            }
        }
    )*};
}

operations! {
    /// Makes or changes a type of blocks. Its result is [`Defined`].
    SetType,
    /// Removes a type that no block uses.
    DeleteType,
    /// Makes or changes shared settings, which a type takes with `use`. Its result is [`Defined`].
    SetSettings,
    /// Removes shared settings that no type uses.
    DeleteSettings,
    /// Adds the draft of a page. Its result is [`Added`].
    AddDocument,
    /// Gives a document another path. Links from other documents follow it. Its result is [`Changed`].
    MoveDocument,
    /// Deletes a draft. Visitors see the page until the next publish with this document. Its result is [`Changed`].
    DeleteDocument,
    /// Makes a draft the same as in a version, with its files. A deleted one comes back. Its result is [`Restored`].
    RestoreDocument,
    /// Adds blocks with all blocks in them. Its result is [`Added`].
    AddBlocks,
    /// Changes some values of a block. Its result is [`Changed`].
    SetBlock,
    /// Moves a block with all blocks in it, inside its document. Its result is [`Changed`].
    MoveBlock,
    /// Deletes a block with all blocks in it. Its result is [`Changed`].
    DeleteBlock,
    /// Makes a new version of the site, which visitors see from then on. Its result is [`Published`].
    ///
    /// Do a dry run first, and show a person its [`Published::changes`]. Then send the same publish with
    /// [`Publish::sha256`]. The server refuses it when a draft, a type or a picture changed in between.
    Publish,
    /// Shows an earlier version to visitors again. The drafts stay as they are. Its result is [`Published`].
    GoBack,
    /// Removes an old version for ever, with all that no other version uses. **Nothing brings it back.**
    EraseVersion,
}

/// Makes the collections for the content of a website. It needs the role `admin`. This operation has no result in
/// [`WriteResult::content`](crate::WriteResult::content). When there is content already, the code of the error is
/// `content_exists`.
pub fn create_content() -> Change {
    Change::operation("create_content", Record::new())
}

impl SetType {
    /// A type with this complete definition, which is a JSON object.
    pub fn new(name: impl Into<String>, definition: impl Into<Value>) -> Self {
        let args = [("name", name.into().into()), ("definition", definition.into())];
        SetType(Change::operation("set_type", args))
    }

    /// The SHA-256 of the definition that you read. A type that exists needs it.
    pub fn expected(mut self, sha256: impl Into<String>) -> Self {
        self.0.set("expected", sha256.into());
        self
    }
}

impl DeleteType {
    /// `expected` is the SHA-256 of the definition that you read.
    pub fn new(name: impl Into<String>, expected: impl Into<String>) -> Self {
        DeleteType(delete_definition("delete_type", name.into(), expected.into()))
    }
}

impl SetSettings {
    /// Shared settings with this name. `settings` is a JSON list, as in the definition of a type.
    pub fn new(name: impl Into<String>, settings: impl Into<Value>) -> Self {
        let args = [("name", name.into().into()), ("settings", settings.into())];
        SetSettings(Change::operation("set_settings", args))
    }

    /// The SHA-256 of the settings that you read. Settings that exist need it.
    pub fn expected(mut self, sha256: impl Into<String>) -> Self {
        self.0.set("expected", sha256.into());
        self
    }
}

impl DeleteSettings {
    /// `expected` is the SHA-256 of the settings that you read.
    pub fn new(name: impl Into<String>, expected: impl Into<String>) -> Self {
        DeleteSettings(delete_definition("delete_settings", name.into(), expected.into()))
    }
}

fn delete_definition(op: &str, name: String, expected: String) -> Change {
    Change::operation(op, [("name", name.into()), ("expected", expected.into())])
}

impl AddDocument {
    /// `path` is the place on the site, such as `blog/first`, or `index` for the first page. The type of the block must
    /// be one for documents.
    pub fn new(path: impl Into<String>, block: NewBlock) -> Self {
        let (block, wrong) = block.into_parts();
        let args = [("path", path.into().into()), ("block", block)];
        AddDocument(Change::operation("add_document", args).or_wrong(wrong))
    }

    /// Gives the document a name for later operations of the same write. A setting of the type `document` and a link in
    /// a rich text can have it in place of an id.
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.0.set("as", name.into());
        self
    }
}

impl MoveDocument {
    /// `seen` is the revision that you read.
    pub fn new(document: i64, path: impl Into<String>, seen: i64) -> Self {
        let args =
            [("document", document.into()), ("path", path.into().into()), ("seen", seen.into())];
        MoveDocument(Change::operation("move_document", args))
    }
}

impl DeleteDocument {
    /// `seen` is the revision that you read.
    pub fn new(document: i64, seen: i64) -> Self {
        let args = [("document", document.into()), ("seen", seen.into())];
        DeleteDocument(Change::operation("delete_document", args))
    }
}

impl RestoreDocument {
    /// The document as it is in this version.
    pub fn new(document: i64, version: i64) -> Self {
        let args = [("document", document.into()), ("version", version.into())];
        RestoreDocument(Change::operation("restore_document", args))
    }

    /// The revision that you read. Only a deleted document does not need it.
    pub fn seen(mut self, revision: i64) -> Self {
        self.0.set("seen", revision);
        self
    }
}

impl AddBlocks {
    /// The first block goes to `at`, and the others follow it.
    pub fn new(at: Place, blocks: impl IntoIterator<Item = NewBlock>) -> Self {
        let mut wrong = None;
        let list = blocks.into_iter().map(|block| {
            let (block, problem) = block.into_parts();
            wrong = wrong.or(problem);
            block
        });
        let list = Value::List(list.collect());
        let change = Change::operation("add_blocks", [("at", at.0.into()), ("blocks", list)]);
        AddBlocks(change.or_wrong(wrong))
    }
}

impl SetBlock {
    /// `settings` is an object with only the values that change. A null removes one.
    pub fn new(block: impl Into<BlockId>, settings: impl Into<Value>) -> Self {
        let settings = settings.into().into_members();
        let wrong = settings.is_none().then_some(NO_OBJECT);
        let args = [("block", block.into().0), ("settings", settings.unwrap_or_default().into())];
        SetBlock(Change::operation("set_block", args).or_wrong(wrong))
    }

    /// The revision that you read. Only a block that the same write added or changed does not need it.
    pub fn seen(mut self, revision: i64) -> Self {
        self.0.set("seen", revision);
        self
    }
}

impl MoveBlock {
    /// Moves the block to this place.
    pub fn new(block: impl Into<BlockId>, at: Place) -> Self {
        let args = [("block", block.into().0), ("at", at.0.into())];
        MoveBlock(Change::operation("move_block", args))
    }

    /// The revision that you read. Only a block that the same write added or changed does not need it.
    pub fn seen(mut self, revision: i64) -> Self {
        self.0.set("seen", revision);
        self
    }
}

impl DeleteBlock {
    /// Deletes this block.
    pub fn new(block: impl Into<BlockId>) -> Self {
        DeleteBlock(Change::operation("delete_block", [("block", block.into().0)]))
    }

    /// The revision that you read. Only a block that the same write added or changed does not need it.
    pub fn seen(mut self, revision: i64) -> Self {
        self.0.set("seen", revision);
        self
    }
}

impl Publish {
    /// `expected` is the version that visitors see now, and `None` before the first publish.
    pub fn new(expected: Option<i64>) -> Self {
        Publish(Change::operation("publish", [("expected", expected.into())]))
    }

    /// The documents that go out. All others stay as visitors see them now. A deleted one goes away.
    pub fn documents(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.0.set("documents", ids.into_iter().collect::<Vec<_>>());
        self
    }

    /// The documents that leave the site. Their drafts stay. **An earlier version still has them.**
    pub fn remove(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.0.set("remove", ids.into_iter().collect::<Vec<_>>());
        self
    }

    /// The hash from [`Published::sha256`] of the dry run. Only a dry run can be without it.
    pub fn sha256(mut self, sha256: impl Into<String>) -> Self {
        self.0.set("sha256", sha256.into());
        self
    }

    /// A name for the version.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.0.set("label", label.into());
        self
    }
}

impl GoBack {
    /// `expected` is the version that visitors see now.
    pub fn new(version: i64, expected: i64) -> Self {
        let args = [("version", version.into()), ("expected", expected.into())];
        GoBack(Change::operation("go_back", args))
    }
}

impl EraseVersion {
    /// It cannot be the version that visitors see.
    pub fn new(version: i64) -> Self {
        EraseVersion(Change::operation("erase_version", [("version", version.into())]))
    }
}

/// Makes the types of the results, which read an entry of
/// [`WriteResult::content`](crate::WriteResult::content).
macro_rules! results {
    ($($(#[$text:meta])* $name:ident {
        $($(#[$about:meta])* $field:ident: $type:ty = $read:expr,)*
    })*) => {$(
        $(#[$text])*
        #[derive(Clone, PartialEq)]
        #[non_exhaustive]
        pub struct $name {
            $($(#[$about])* pub $field: $type,)*
            /// The members that this version does not read.
            pub other: Record,
        }

        impl $name {
            fn read(entry: AnyJson) -> Option<Self> {
                let AnyJson::Object(mut entry) = entry else { return None };
                $(let $field = $read(&mut entry)?;)*
                Some($name { $($field,)* other: entry.into() })
            }
        }

        /// Reads an entry of the results. An error means that the entry has another form. It says nothing about the
        /// write, which is saved.
        impl TryFrom<&Json> for $name {
            type Error = Error;

            fn try_from(entry: &Json) -> Result<Self, Error> {
                let error = || Error::protocol("result", "the entry is not the result of this operation");
                entry.read().ok().and_then(Self::read).ok_or_else(error)
            }
        }

        /// Hides the content.
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(stringify!($name))
            }
        }
    )*};
}

results! {
    /// The result of [`AddDocument`] and [`AddBlocks`].
    Added {
        /// The id of the document.
        document: i64 = |all| id(all, "document"),
        /// Its new revision, for the `seen` of the next change.
        revision: i64 = |all| id(all, "revision"),
        /// The ids of all new blocks, each one before the blocks in it.
        blocks: Vec<i64> = |all| ids(all, "blocks"),
        /// The ids of the blocks that have a name for this write.
        names: BTreeMap<String, i64> = |all| maybe(all, "names", id_map),
    }

    /// The result of an operation that changes, moves or deletes a document or a block.
    Changed {
        /// The id of the document. It is `None` for a change of a block.
        document: Option<i64> = |all| maybe(all, "document", |value| as_id(&value).map(Some)),
        /// The id of the block. It is `None` for a change of a document.
        block: Option<i64> = |all| maybe(all, "block", |value| as_id(&value).map(Some)),
        /// The new revision, for the `seen` of the next change.
        revision: i64 = |all| id(all, "revision"),
    }

    /// The result of [`RestoreDocument`].
    Restored {
        /// The id of the document.
        document: i64 = |all| id(all, "document"),
        /// Its new revision, for the `seen` of the next change.
        revision: i64 = |all| id(all, "revision"),
        /// The files that have another record now: the id in the version, and the id now.
        media_ids: BTreeMap<i64, i64> = |all| maybe(all, "media_ids", |media| {
            id_map(media)?.into_iter().map(|(old, now)| Some((old.parse().ok()?, now))).collect()
        }),
        /// The documents that are deleted, and that this one links to. A publish needs them back, or without the links.
        deleted_documents: Vec<i64> = |all| maybe(all, "deleted_documents", id_list),
    }

    /// The result of [`SetType`] and [`SetSettings`].
    Defined {
        /// The name of the type or of the shared settings.
        name: String = |all: &mut Members| {
            let name = if all.contains_key("type") { "type" } else { "settings" };
            text(all, name)
        },
        /// The SHA-256 of the definition, for the `expected` of the next change.
        sha256: String = |all| text(all, "sha256"),
        /// Is false when the same definition was there already.
        changed: bool = |all: &mut Members| all.remove("changed")?.as_bool(),
        /// After [`SetSettings`], the types that use these settings. They can have a new hash.
        types: Vec<Defined> = |all| maybe(all, "types", |types| match types {
            AnyJson::Array(list) => list.into_iter().map(Defined::read).collect(),
            _ => None,
        }),
    }

    /// The result of [`Publish`] and [`GoBack`].
    Published {
        /// The new version. It is `None` after a dry run.
        version: Option<i64> = |all| maybe(all, "version", |value| as_id(&value).map(Some)),
        /// The hash of the version, for [`Publish::sha256`].
        sha256: String = |all| text(all, "sha256"),
        /// What happens to each document of the publish.
        changes: Vec<PageChange> = |all| maybe(all, "changes", |value| match value {
            AnyJson::Array(list) => list.into_iter().map(PageChange::read).collect(),
            _ => None,
        }),
    }

    /// What a publish does to one document.
    PageChange {
        /// The id of the document.
        document: i64 = |all| id(all, "document"),
        /// Its path on the site.
        path: String = |all| text(all, "path"),
        /// Such as `new`, `changed`, `same` or `removed`.
        change: String = |all| text(all, "change"),
        /// The path that visitors see now, when it is another one.
        path_before: Option<String> = |all| maybe(all, "path_before", |value| {
            value.as_str().map(|text| Some(text.to_owned()))
        }),
        /// After a dry run of [`Publish::remove`], those of the last 20 versions that still have the page.
        still_in: Vec<i64> = |all| maybe(all, "still_in", id_list),
    }
}

type Members = serde_json::Map<String, AnyJson>;

fn as_id(value: &AnyJson) -> Option<i64> {
    value.as_i64().filter(|id| *id > 0)
}

fn id(all: &mut Members, name: &str) -> Option<i64> {
    as_id(&all.remove(name)?)
}

fn text(all: &mut Members, name: &str) -> Option<String> {
    match all.remove(name)? {
        AnyJson::String(text) => Some(text),
        _ => None,
    }
}

fn ids(all: &mut Members, name: &str) -> Option<Vec<i64>> {
    id_list(all.remove(name)?)
}

fn id_list(value: AnyJson) -> Option<Vec<i64>> {
    value.as_array()?.iter().map(as_id).collect()
}

fn id_map(value: AnyJson) -> Option<BTreeMap<String, i64>> {
    value.as_object()?.iter().map(|(name, id)| Some((name.clone(), as_id(id)?))).collect()
}

/// Reads a member that the server leaves out when it has nothing to say.
fn maybe<T: Default>(
    all: &mut Members,
    name: &str,
    read: impl FnOnce(AnyJson) -> Option<T>,
) -> Option<T> {
    all.remove(name).map_or_else(|| Some(T::default()), read)
}
