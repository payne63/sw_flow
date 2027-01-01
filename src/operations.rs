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
