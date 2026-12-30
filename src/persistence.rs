//! JSON save/load of the graph currently on screen.
//!
//! The file wraps the serde serialization of jellyflow's `Graph` (nodes,
//! ports and edges with their ids, positions, sizes and hierarchy links)
//! in a versioned envelope, together with the canvas `ViewState` (viewport,
//! folds, selection) so a loaded graph reappears exactly as it was saved.

use crate::node_data::NodeData;
#[cfg(test)]
use crate::workflow::CanvasStore;
use jellyflow::{Graph, ViewState};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Identifier written in every save file; loading refuses anything else.
pub(crate) const GRAPH_FORMAT: &str = "sw_flow-graph";
/// Envelope version; bump when the payload shape changes incompatibly.
pub(crate) const GRAPH_VERSION: u32 = 1;

/// Versioned envelope of a saved graph.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct SavedGraph {
    format: String,
    version: u32,
    /// View state at save time; `None` in files written without one.
    view: Option<ViewState>,
    graph: Graph<NodeData, (), ()>,
}

impl SavedGraph {
    pub(crate) fn new(graph: Graph<NodeData, (), ()>, view: Option<ViewState>) -> Self {
        Self {
            format: GRAPH_FORMAT.to_owned(),
            version: GRAPH_VERSION,
            view,
            graph,
        }
    }

    pub(crate) fn view(&self) -> Option<&ViewState> {
        self.view.as_ref()
    }

    pub(crate) fn into_graph(self) -> Graph<NodeData, (), ()> {
        self.graph
    }

    /// The pretty-JSON payload of this envelope.
    pub(crate) fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|error| error.to_string())
    }
}

/// Serialize the store's graph (and view state) to `path` as pretty JSON.
/// Test helper: the interactive save handler snapshots on the foreground and
/// writes on a worker thread instead.
#[cfg(test)]
pub(crate) fn save_graph_to_path(
    store: &CanvasStore,
    view: Option<ViewState>,
    path: &Path,
) -> Result<(), String> {
    let saved = SavedGraph::new(store.graph().clone(), view);
    std::fs::write(path, saved.to_json()?).map_err(|error| error.to_string())
}

/// Read and validate a save file. The caller applies the graph through
/// `GraphStore::replace_graph`, which validates the snapshot as well.
pub(crate) fn load_graph_from_path(path: &Path) -> Result<SavedGraph, String> {
    let json = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let saved: SavedGraph = serde_json::from_str(&json).map_err(|error| error.to_string())?;
    if saved.format != GRAPH_FORMAT {
        return Err(format!(
            "Ce fichier n'est pas une sauvegarde sw_flow (format « {} » trouvé, « {GRAPH_FORMAT} » attendu).",
            saved.format
        ));
    }
    if saved.version != GRAPH_VERSION {
        return Err(format!(
            "Version de sauvegarde inattendue : ce fichier est en version {}, alors que cette application attend la version {GRAPH_VERSION}. Chargez-le avec une version compatible de sw_flow, ou resauvegardez le graphe depuis l'application qui l'a créé.",
            saved.version
        ));
    }
    Ok(saved)
}
