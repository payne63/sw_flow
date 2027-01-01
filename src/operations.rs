//! Execution of operation-node actions against SolidWorks through the
//! `solidworks-automation` COM crate, plus the pure filesystem searches the
//! operations rely on (plan lookup).
//!
//! COM objects are bound to the thread that created them, so each operation
//! runs as one synchronous block on a single worker thread: initialize a
//! temporary STA apartment, connect to SolidWorks, run the operation, shut
//! down, and drop everything before the thread returns. No COM object ever
//! crosses a thread boundary.

use crate::flatlist::{DxfQuantityRow, write_dxf_quantities_excel};
use std::path::{Path, PathBuf};

/// Search the drawings (`.slddrw`) sharing the source file's name in the same
/// directory, compared case-insensitively on both the stem and the extension.
/// Returns every match sorted by path; empty when the directory cannot be
/// read, the source has no parent or stem, or nothing matches.
pub(crate) fn find_plan_files(source_path: &Path) -> Vec<PathBuf> {
    let Some(directory) = source_path.parent() else {
        return Vec::new();
    };
    let Some(stem) = source_path.file_stem().and_then(|stem| stem.to_str()) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut plans: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("slddrw"))
                && path
                    .file_stem()
                    .and_then(|candidate| candidate.to_str())
                    .is_some_and(|candidate| candidate.eq_ignore_ascii_case(stem))
        })
        .collect();
    plans.sort();
    plans
}

/// Outcome of a flat-pattern DXF creation.
#[derive(Debug)]
pub(crate) struct DxfCreationOutcome {
    /// Folder the DXF files were written to (`dxf auto` next to the assembly).
    pub output_directory: PathBuf,
    /// Number of successfully exported flat patterns.
    pub exported: usize,
    /// Per-file failure messages; empty when everything succeeded.
    pub failures: Vec<String>,
    /// Quantity recap workbook written next to the DXF files: the written
    /// path on success, the error message on failure. A recap failure does
    /// not affect the DXF export itself.
    pub quantity_excel: Result<PathBuf, String>,
}

/// Keep the recap rows of the parts whose DXF export succeeded: a failure
/// message starts with the part's document path (`"{path} : {error}"`), so
/// the failed rows are exactly the ones matching a failure prefix.
pub(crate) fn exported_quantity_rows(
    rows: Vec<DxfQuantityRow>,
    failures: &[String],
) -> Vec<DxfQuantityRow> {
    rows.into_iter()
        .filter(|row| {
            let prefix = format!("{} : ", Path::new(&row.file).display());
            !failures.iter().any(|failure| failure.starts_with(&prefix))
        })
        .collect()
}

/// Outcome of a STEP creation.
#[derive(Debug)]
pub(crate) struct StepCreationOutcome {
    /// Number of successfully exported STEP files.
    pub exported: usize,
    /// Per-file failure messages; empty when everything succeeded.
    pub failures: Vec<String>,
}

/// Outcome of a print run.
#[derive(Debug)]
pub(crate) struct PrintOutcome {
    /// Number of successfully printed drawings.
    pub printed: usize,
    /// Per-file failure messages; empty when everything succeeded.
    pub failures: Vec<String>,
}

/// Outcome of a PDF export run.
#[derive(Debug)]
pub(crate) struct PdfOutcome {
    /// Number of successfully exported PDF files.
    pub exported: usize,
    /// Per-file failure messages; empty when everything succeeded.
    pub failures: Vec<String>,
}

/// Paper-size group of a drawing, after its sheet format: small formats go
/// to the A4-A3 printer, large formats to the A2-A1-A0 one. `None` for a
/// format the print run does not support ("Autre" and anything unknown).
pub(crate) fn paper_size_group(format: &str) -> Option<PaperSizeGroup> {
    match format.to_ascii_uppercase().as_str() {
        "A4" | "A3" => Some(PaperSizeGroup::Small),
        "A2" | "A1" | "A0" => Some(PaperSizeGroup::Large),
        _ => None,
    }
}

/// The two printer combobox slots of a Print operation node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PaperSizeGroup {
    /// A4 and A3 plans.
    Small,
    /// A2, A1 and A0 plans.
    Large,
}

impl PaperSizeGroup {
    /// Caption of the combobox slot serving this group, used in messages.
    pub(crate) fn caption(self) -> &'static str {
        match self {
            Self::Small => "A4-A3",
            Self::Large => "A2-A1-A0",
        }
    }
}

/// Export the flat-pattern DXFs of an assembly's sheet-metal parts, then
/// write a quantity recap workbook (`quantites_dxf.xlsx`) into the output
/// directory, listing each successfully exported part with its total
/// quantity (`quantity_rows`, collected from the graph by the caller).
///
/// Must be called on a dedicated worker thread: the whole COM sequence
/// (apartment, connection, export, shutdown) happens here, on this thread.
/// `progress` is called on this same thread at each stage boundary so the
/// caller can surface the operation's state while it runs.
pub(crate) fn run_dxf_creation(
    assembly_path: &str,
    sheet_metal_paths: &[String],
    quantity_rows: Vec<DxfQuantityRow>,
    progress: impl Fn(&str),
) -> Result<DxfCreationOutcome, String> {
    progress("Initialisation de SolidWorks…");
    let apartment = solidworks_automation::ComApartment::initialize()
        .map_err(|error| format!("Initialisation COM impossible : {error:?}"))?;
    progress("Connexion à SolidWorks…");
    let app = solidworks_automation::SolidWorksApp::connect()
        .map_err(|error| format!("Connexion à SolidWorks impossible : {error:?}"))?;

    progress(&format!("Export de {} fichier(s)…", sheet_metal_paths.len()));
    let result = app
        .export_sheet_metal_dxf(assembly_path, sheet_metal_paths)
        .map_err(|error| format!("{error:?}"));
    progress("Fermeture de SolidWorks…");
    let shutdown = app
        .shutdown()
        .map_err(|error| format!("Fermeture de SolidWorks impossible : {error:?}"));

    drop(app);
    drop(apartment);

    let (output_directory, exported, failures) = result?;
    shutdown?;
    // Quantity recap next to the DXF files, listing only the parts whose
    // export succeeded. A pure Rust file write, safe on this worker thread.
    let recap_rows = exported_quantity_rows(quantity_rows, &failures);
    let recap_path = output_directory.join("quantites_dxf.xlsx");
    let quantity_excel = write_dxf_quantities_excel(&recap_rows, &recap_path).map(|_| recap_path);
    Ok(DxfCreationOutcome {
        output_directory,
        exported,
        failures,
        quantity_excel,
    })
}

/// Export the given parts and assemblies to STEP AP214 next to their source
/// files (same name, `.step` extension).
///
/// Must be called on a dedicated worker thread: the whole COM sequence
/// (apartment, connection, export, shutdown) happens here, on this thread.
/// `progress` is called on this same thread at each stage boundary so the
/// caller can surface the operation's state while it runs.
pub(crate) fn run_step_creation(
    file_paths: &[String],
    progress: impl Fn(&str),
) -> Result<StepCreationOutcome, String> {
    progress("Initialisation de SolidWorks…");
    let apartment = solidworks_automation::ComApartment::initialize()
        .map_err(|error| format!("Initialisation COM impossible : {error:?}"))?;
    progress("Connexion à SolidWorks…");
    let app = solidworks_automation::SolidWorksApp::connect()
        .map_err(|error| format!("Connexion à SolidWorks impossible : {error:?}"))?;

    progress(&format!("Export STEP de {} fichier(s)…", file_paths.len()));
    let result = app
        .export_step_files(file_paths)
        .map_err(|error| format!("{error:?}"));
    progress("Fermeture de SolidWorks…");
    let shutdown = app
        .shutdown()
        .map_err(|error| format!("Fermeture de SolidWorks impossible : {error:?}"));

    drop(app);
    drop(apartment);

    let (exported, failures) = result?;
    shutdown?;
    Ok(StepCreationOutcome {
        exported,
        failures,
    })
}

/// Print the given drawings, each on the printer picked for its paper
/// format: A4-A3 plans go to `printer_a4_a3`, A2-A1-A0 plans to
/// `printer_a2_a0`. Each drawing's format is read fresh from SolidWorks
/// before printing, and `print_drawing` re-checks it against the format it
/// reads itself. A drawing whose format has no picked printer, or whose
/// format is unsupported, is reported as a per-file failure and the run
/// continues with the next drawing.
///
/// Must be called on a dedicated worker thread: the whole COM sequence
/// (apartment, connection, printing, shutdown) happens here, on this thread.
/// `progress` is called on this same thread at each stage boundary so the
/// caller can surface the operation's state while it runs.
pub(crate) fn run_print_drawings(
    file_paths: &[String],
    printer_a4_a3: Option<&str>,
    printer_a2_a0: Option<&str>,
    progress: impl Fn(&str),
) -> Result<PrintOutcome, String> {
    progress("Initialisation de SolidWorks…");
    let apartment = solidworks_automation::ComApartment::initialize()
        .map_err(|error| format!("Initialisation COM impossible : {error:?}"))?;
    progress("Connexion à SolidWorks…");
    let app = solidworks_automation::SolidWorksApp::connect()
        .map_err(|error| format!("Connexion à SolidWorks impossible : {error:?}"))?;

    let mut printed = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for (index, file_path) in file_paths.iter().enumerate() {
        let file_name = Path::new(file_path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_path.clone());
        progress(&format!(
            "Impression {}/{} : {file_name}…",
            index + 1,
            file_paths.len()
        ));
        let job = (|| {
            let format = app
                .drawing_paper_size(file_path)
                .map_err(|error| format!("{error:?}"))?;
            let Some(group) = paper_size_group(&format) else {
                return Err(format!("Format papier « {format} » non pris en charge."));
            };
            let printer = match group {
                PaperSizeGroup::Small => printer_a4_a3,
                PaperSizeGroup::Large => printer_a2_a0,
            };
            let Some(printer) = printer else {
                return Err(format!(
                    "Aucune imprimante choisie pour les formats {} (combobox du nœud).",
                    group.caption()
                ));
            };
            app.print_drawing(file_path, &format, printer)
                .map_err(|error| format!("{error:?}"))
        })();
        match job {
            Ok(()) => printed += 1,
            Err(error) => failures.push(format!("{file_name} : {error}")),
        }
    }

    progress("Fermeture de SolidWorks…");
    let shutdown = app
        .shutdown()
        .map_err(|error| format!("Fermeture de SolidWorks impossible : {error:?}"));

    drop(app);
    drop(apartment);

    shutdown?;
    Ok(PrintOutcome { printed, failures })
}

/// Export the given drawings to PDF next to their source files (same name,
/// `.pdf` extension), through SolidWorks' save-as PDF: every sheet of each
/// drawing, silently. The library's `export_drawing_pdfs` collects per-file
/// failures without interrupting the following exports.
///
/// Must be called on a dedicated worker thread: the whole COM sequence
/// (apartment, connection, export, shutdown) happens here, on this thread.
/// `progress` is called on this same thread at each stage boundary so the
/// caller can surface the operation's state while it runs.
pub(crate) fn run_pdf_export(
    file_paths: &[String],
    progress: impl Fn(&str),
) -> Result<PdfOutcome, String> {
    progress("Initialisation de SolidWorks…");
    let apartment = solidworks_automation::ComApartment::initialize()
        .map_err(|error| format!("Initialisation COM impossible : {error:?}"))?;
    progress("Connexion à SolidWorks…");
    let app = solidworks_automation::SolidWorksApp::connect()
        .map_err(|error| format!("Connexion à SolidWorks impossible : {error:?}"))?;

    progress(&format!("Export PDF de {} fichier(s)…", file_paths.len()));
    let result = app
        .export_drawing_pdfs(file_paths)
        .map_err(|error| format!("{error:?}"));
    progress("Fermeture de SolidWorks…");
    let shutdown = app
        .shutdown()
        .map_err(|error| format!("Fermeture de SolidWorks impossible : {error:?}"));

    drop(app);
    drop(apartment);

    let (exported, failures) = result?;
    shutdown?;
    Ok(PdfOutcome {
        exported,
        failures,
    })
}

/// Open a file in SolidWorks and bring its window to the foreground.
///
/// Must be called on a dedicated worker thread: the COM sequence (apartment,
/// connection, open) happens here, on this thread. Unlike the export
/// operations, SolidWorks is deliberately left running with the document
/// open — that is the point of the action — so no shutdown happens here.
pub(crate) fn run_open_file(file_path: &str) -> Result<(), String> {
    let apartment = solidworks_automation::ComApartment::initialize()
        .map_err(|error| format!("Initialisation COM impossible : {error:?}"))?;
    let app = solidworks_automation::SolidWorksApp::connect()
        .map_err(|error| format!("Connexion à SolidWorks impossible : {error:?}"))?;
    let result = app
        .open_file_and_activate(file_path)
        .map_err(|error| format!("{error:?}"));
    drop(app);
    drop(apartment);
    result
}

/// Open a file or folder with the OS default handler — Excel for workbooks,
/// Explorer for folders. Used by the "Afficher après opération" checkbox
/// when an operation finishes: fire-and-forget, without a console window
/// flash, and never for the DXF files themselves (the caller chooses what
/// to pass).
pub(crate) fn open_with_os(path: &Path) {
    use std::os::windows::process::CommandExt;
    let path = path.to_string_lossy().into_owned();
    let _ = std::process::Command::new("cmd")
        .arg("/C")
        .arg("start")
        .arg("")
        .arg(&path)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Names of the printers installed on this machine, enumerated through the
/// Windows spooler (local printers and network connections), sorted and
/// deduplicated. Blocking spooler call: run it on a worker thread. Returns
/// an empty list when the spooler cannot be reached.
#[cfg(windows)]
pub(crate) fn available_printers() -> Vec<String> {
    use windows::Win32::Graphics::Printing::{
        EnumPrintersW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_INFO_2W,
    };
    use windows::core::PCWSTR;

    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    unsafe {
        // First call only sizes the buffer (it fails with
        // ERROR_INSUFFICIENT_BUFFER, which is expected here).
        let mut needed = 0u32;
        let mut returned = 0u32;
        let _ = EnumPrintersW(flags, PCWSTR::null(), 2, None, &mut needed, &mut returned);
        if needed == 0 {
            return Vec::new();
        }
        // u64 backing keeps the buffer aligned for PRINTER_INFO_2W reads.
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        let byte_slice = std::slice::from_raw_parts_mut(
            buffer.as_mut_ptr() as *mut u8,
            needed as usize,
        );
        if EnumPrintersW(flags, PCWSTR::null(), 2, Some(byte_slice), &mut needed, &mut returned)
            .is_err()
        {
            return Vec::new();
        }
        let infos = std::slice::from_raw_parts(
            buffer.as_ptr() as *const PRINTER_INFO_2W,
            returned as usize,
        );
        let mut names: Vec<String> = infos
            .iter()
            .filter_map(|info| info.pPrinterName.to_string().ok())
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

/// Non-Windows stub: no spooler to enumerate.
#[cfg(not(windows))]
pub(crate) fn available_printers() -> Vec<String> {
    Vec::new()
}
