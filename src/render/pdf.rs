//! The PDF, laid out by Typst in-process from `resources/pdf/invoice.typ`, or the application's
//! `resources/views/vendor/invoices/invoice.typ`. The template reads the [`Document`] from
//! `invoice.json`. Its fonts are Typst's own, embedded, then the application's in
//! `resources/fonts` for the characters Typst's lack, so a PDF is the same on every server.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use laravel::task;
use typst::diag::{FileError, FileResult, SourceDiagnostic};
use typst::foundations::{Bytes, Datetime, Smart};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World, WorldExt};
use typst_layout::PagedDocument;
use typst_pdf::{PdfOptions, PdfStandard, PdfStandards, Timestamp};

use super::Document;
use crate::{Error, Invoice};

/// The package's template.
const TEMPLATE: &str = include_str!("../../resources/pdf/invoice.typ");

/// What every render shares, as it's costly to build: the standard library and Typst's fonts.
struct Shared {
    library: LazyHash<Library>,
    book: FontBook,
    fonts: Vec<Font>,
}

static SHARED: LazyLock<Shared> = LazyLock::new(|| {
    let fonts: Vec<Font> = typst_assets::fonts()
        .flat_map(|data| Font::iter(Bytes::new(data)))
        .collect();
    Shared {
        library: LazyHash::new(Library::default()),
        book: FontBook::from_fonts(&fonts),
        fonts,
    }
});

/// `document`, of `invoice`, as a PDF/A-3u, on a blocking thread as layout is all CPU.
pub(crate) async fn render(document: &Document, invoice: &Invoice) -> laravel::Result<Vec<u8>> {
    let template = template();
    let fonts = laravel::config().app.resource_path("fonts");
    let data = serde_json::to_vec(document)?;
    let ident = invoice.name();
    // PDF/A needs a date: the issue date, or for a draft, today...
    let date = invoice.issue_date.unwrap_or_else(laravel::time::today);
    Ok(task::spawn_blocking(move || compile(&template, &fonts, data, &ident, date)).await??)
}

/// The application's fonts in `dir`, by file name, so every server lays a PDF out alike.
// ponytail: read on every render, which is once an invoice; cache them per directory if drafts'
// PDFs with large fonts get slow.
fn fonts(dir: &Path) -> Vec<Font> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    matches!(extension.to_lowercase().as_str(), "ttf" | "otf" | "ttc")
                })
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| std::fs::read(path).ok())
        .flat_map(|data| Font::iter(Bytes::new(data)))
        .collect()
}

/// The application's template if it has one, else the package's.
fn template() -> String {
    let path = laravel::config()
        .app
        .resource_path("views/vendor/invoices/invoice.typ");
    std::fs::read_to_string(path).unwrap_or_else(|_| TEMPLATE.to_owned())
}

fn compile(
    template: &str,
    fonts_in: &Path,
    data: Vec<u8>,
    ident: &str,
    date: laravel::time::civil::Date,
) -> Result<Vec<u8>, Error> {
    let main = file("invoice.typ")?;
    let fonts = fonts(fonts_in);
    let mut book = SHARED.book.clone();
    for font in &fonts {
        book.push(font.info().clone());
    }
    let world = Page {
        main: Source::new(main, template.to_owned()),
        data: Bytes::new(data),
        data_id: file("invoice.json")?,
        book: LazyHash::new(book),
        fonts,
    };
    let compiled = typst::compile::<PagedDocument>(&world);
    for warning in &compiled.warnings {
        tracing::debug!("invoice template: {}", warning.message);
    }
    let document = compiled.output.map_err(|errors| report(&world, &errors))?;
    // The same bytes for the same invoice: its number as the PDF's identifier, and its issue
    // date as the creation date...
    let timestamp = u8::try_from(date.month())
        .ok()
        .zip(u8::try_from(date.day()).ok())
        .and_then(|(month, day)| Datetime::from_ymd_hms(date.year().into(), month, day, 0, 0, 0))
        .map(Timestamp::new_utc);
    let options = PdfOptions {
        ident: Smart::Custom(ident.to_owned()),
        timestamp,
        standards: PdfStandards::new(&[PdfStandard::A_3u]).map_err(|error| Error::Render {
            message: error.message().to_string(),
        })?,
        ..PdfOptions::default()
    };
    typst_pdf::pdf(&document, &options).map_err(|errors| report(&world, &errors))
}

fn file(name: &str) -> Result<FileId, Error> {
    let path = VirtualPath::new(name).map_err(|error| Error::Render {
        message: format!("{name}: {error:?}"),
    })?;
    Ok(FileId::new(RootedPath::new(VirtualRoot::Project, path)))
}

/// Typst's errors as one message: the characters no font has, which PDF/A can't show, or each
/// error's line and column, and its hints.
fn report(world: &Page, errors: &[SourceDiagnostic]) -> Error {
    let missing: BTreeSet<char> = String::from_utf8_lossy(world.data.as_slice())
        .chars()
        .filter(|char| !char.is_whitespace() && !world.has(*char))
        .collect();
    if !missing.is_empty() {
        let missing: Vec<String> = missing
            .into_iter()
            .map(|char| format!("`{char}` (U+{:04X})", u32::from(char)))
            .collect();
        return Error::Render {
            message: format!(
                "no font has {}: add a font that has them, such as one of the Noto fonts, to resources/fonts",
                missing.join(", ")
            ),
        };
    }
    let lines: Vec<String> = errors
        .iter()
        .map(|error| {
            let at = world
                .range(error.span)
                .and_then(|range| world.main.lines().byte_to_line_column(range.start))
                .map(|(line, column)| format!("invoice.typ:{}:{}: ", line + 1, column + 1))
                .unwrap_or_default();
            let hints: String = error
                .hints
                .iter()
                .map(|hint| format!(" (hint: {})", hint.v))
                .collect();
            format!("{at}{}{hints}", error.message)
        })
        .collect();
    Error::Render {
        message: lines.join("; "),
    }
}

/// One render: the template and its data, and nothing else to read, with Typst's fonts and the
/// application's after them.
struct Page {
    main: Source,
    data: Bytes,
    data_id: FileId,
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
}

impl Page {
    /// Whether a font has `char`.
    fn has(&self, char: char) -> bool {
        (SHARED.fonts.iter().chain(&self.fonts))
            .any(|font| font.info().coverage.contains(u32::from(char)))
    }
}

impl World for Page {
    fn library(&self) -> &LazyHash<Library> {
        &SHARED.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.book
    }

    fn main(&self) -> FileId {
        self.main.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main.id() {
            Ok(self.main.clone())
        } else {
            Err(FileError::NotSource)
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.data_id {
            Ok(self.data.clone())
        } else if id == self.main.id() {
            Ok(Bytes::from_string(self.main.clone()))
        } else {
            Err(FileError::AccessDenied)
        }
    }

    fn font(&self, index: usize) -> Option<Font> {
        let theirs = |index: usize| self.fonts.get(index.checked_sub(SHARED.fonts.len())?);
        SHARED.fonts.get(index).or_else(|| theirs(index)).cloned()
    }

    fn today(&self, _offset: Option<typst::foundations::Duration>) -> Option<Datetime> {
        let today = laravel::time::today();
        Datetime::from_ymd(
            today.year().into(),
            today.month().try_into().ok()?,
            today.day().try_into().ok()?,
        )
    }
}
