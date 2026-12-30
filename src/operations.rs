//! Execution of operation-node actions against SolidWorks through the
//! `solidworks-automation` COM crate.
//!
//! COM objects are bound to the thread that created them, so each operation
//! runs as one synchronous block on a single worker thread: initialize a
//! temporary STA apartment, connect to SolidWorks, run the operation, shut
//! down, and drop everything before the thread returns. No COM object ever
//! crosses a thread boundary.

use std::path::PathBuf;

/// Outcome of a flat-pattern DXF creation.
#[derive(Debug)]
pub(crate) struct DxfCreationOutcome {
    /// Folder the DXF files were written to (`dxf auto` next to the assembly).
    pub output_directory: PathBuf,
    /// Number of successfully exported flat patterns.
    pub exported: usize,
    /// Per-file failure messages; empty when everything succeeded.
    pub failures: Vec<String>,
}

/// Outcome of a STEP creation.
#[derive(Debug)]
pub(crate) struct StepCreationOutcome {
    /// Number of successfully exported STEP files.
    pub exported: usize,
    /// Per-file failure messages; empty when everything succeeded.
    pub failures: Vec<String>,
}

/// Export the flat-pattern DXFs of an assembly's sheet-metal parts.
///
/// Must be called on a dedicated worker thread: the whole COM sequence
/// (apartment, connection, export, shutdown) happens here, on this thread.
/// `progress` is called on this same thread at each stage boundary so the
/// caller can surface the operation's state while it runs.
pub(crate) fn run_dxf_creation(
    assembly_path: &str,
    sheet_metal_paths: &[String],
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
    Ok(DxfCreationOutcome {
        output_directory,
        exported,
        failures,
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
