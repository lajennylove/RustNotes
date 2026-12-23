//! The Typst world PDFs are laid out in: one generated source, the note's
//! images and drawings as files, and fonts (bundled Libertinus plus every
//! system font, each read only when Typst uses it).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use typst::diag::{FileError, FileResult};
use typst::foundations::{Bytes, Datetime};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook, FontInfo};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};

enum Slot {
    Bundled(Font),
    /// A system font: its database id and face index, read when first used.
    System(fontdb::ID),
}

struct Fonts {
    book: LazyHash<FontBook>,
    slots: Vec<Slot>,
    db: fontdb::Database,
    loaded: Mutex<HashMap<usize, Option<Font>>>,
    library: LazyHash<Library>,
}

/// Built once per run: listing the system fonts reads each file's tables
/// (memory-mapped), which takes a moment.
static FONTS: LazyLock<Fonts> = LazyLock::new(|| {
    let mut book = FontBook::new();
    let mut slots = Vec::new();
    for data in math::FONTS {
        for font in Font::iter(Bytes::new(data)) {
            book.push(font.info().clone());
            slots.push(Slot::Bundled(font));
        }
    }
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    for face in db.faces() {
        let info = db.with_face_data(face.id, FontInfo::new);
        if let Some(Some(info)) = info {
            book.push(info);
            slots.push(Slot::System(face.id));
        }
    }
    Fonts {
        book: LazyHash::new(book),
        slots,
        db,
        loaded: Mutex::new(HashMap::new()),
        library: LazyHash::new(Library::default()),
    }
});

pub(crate) struct Doc {
    main: Source,
    files: HashMap<FileId, Bytes>,
}

pub(crate) fn file_id(path: &str) -> FileId {
    RootedPath::new(
        VirtualRoot::Project,
        VirtualPath::new(path).expect("generated paths are valid"),
    )
    .intern()
}

impl Doc {
    pub(crate) fn new(main: String, files: Vec<(String, Vec<u8>)>) -> Self {
        Self {
            main: Source::new(file_id("/main.typ"), main),
            files: files
                .into_iter()
                .map(|(p, b)| (file_id(&p), Bytes::new(b)))
                .collect(),
        }
    }
}

impl World for Doc {
    fn library(&self) -> &LazyHash<Library> {
        &FONTS.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &FONTS.book
    }

    fn main(&self) -> FileId {
        self.main.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main.id() {
            Ok(self.main.clone())
        } else {
            Err(FileError::NotFound(id.vpath().get_without_slash().into()))
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.files
            .get(&id)
            .cloned()
            .ok_or_else(|| FileError::NotFound(id.vpath().get_without_slash().into()))
    }

    fn font(&self, index: usize) -> Option<Font> {
        let fonts = &*FONTS;
        match fonts.slots.get(index)? {
            Slot::Bundled(font) => Some(font.clone()),
            Slot::System(id) => fonts
                .loaded
                .lock()
                .unwrap()
                .entry(index)
                .or_insert_with(|| {
                    fonts
                        .db
                        .with_face_data(*id, |data, i| Font::new(Bytes::new(data.to_vec()), i))
                        .flatten()
                })
                .clone(),
        }
    }

    fn today(&self, _offset: Option<typst::foundations::Duration>) -> Option<Datetime> {
        None
    }
}
