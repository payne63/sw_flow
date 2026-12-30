//! Flat parts list ("Extraction à plat"): an Excel workbook built purely
//! from the graph nodes — no SolidWorks automation involved.
//!
//! Every item present on screen — parts, sub-assemblies and the main
//! assembly — contributes its reference (code), designation and quantity;
//! rows are grouped by reference and the quantities are summed across all
//! assemblies, so each reference appears exactly once.

use crate::node_data::{NodeData, SolidWorksFileKind, description, part_number};
use jellyflow::Graph;
use rust_xlsxwriter::{Format, Workbook};
use std::collections::BTreeMap;
use std::path::Path;

/// One row of the flat parts list: a reference, its designation and the
/// total quantity summed across every assembly on screen.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlatPartRow {
    pub reference: String,
    pub designation: String,
    pub quantity: u32,
}

/// Collect the flat parts list from the graph: every BOM component (parts
/// and sub-assemblies) plus each main assembly input node, grouped by
/// reference with quantities summed across all assemblies, sorted by
/// reference. Main assemblies count once each.
pub(crate) fn collect_flat_part_rows(graph: &Graph<NodeData, (), ()>) -> Vec<FlatPartRow> {
    let mut rows: BTreeMap<String, FlatPartRow> = BTreeMap::new();
    for node in graph.nodes.values() {
        let (document, properties, quantity) = match &node.data {
            NodeData::BomComponent {
                path,
                file_path,
                quantity,
                properties,
                ..
            } => (
                file_path
                    .as_deref()
                    .map(Path::new)
                    .unwrap_or_else(|| Path::new(path)),
                properties,
                *quantity,
            ),
            NodeData::SolidWorksInput {
                path,
                file_kind: SolidWorksFileKind::Assembly,
                properties,
                ..
            } => (path.as_path(), properties, 1),
            _ => continue,
        };
        let reference = part_number(properties, document);
        let entry = rows.entry(reference.clone()).or_insert_with(|| FlatPartRow {
            reference,
            designation: description(properties),
            quantity: 0,
        });
        entry.quantity += quantity;
    }
    rows.into_values().collect()
}

/// Write the flat parts list as an Excel workbook: one row per reference,
/// columns Référence / Désignation / Quantité.
pub(crate) fn write_flat_parts_excel(rows: &[FlatPartRow], path: &Path) -> Result<(), String> {
    let mut workbook = Workbook::new();
    let bold = Format::new().set_bold();
    {
        let worksheet = workbook.add_worksheet();
        worksheet
            .set_name("Pièces à plat")
            .map_err(|error| error.to_string())?;
        worksheet
            .set_column_width(0, 24.0)
            .and_then(|sheet| sheet.set_column_width(1, 50.0))
            .and_then(|sheet| sheet.set_column_width(2, 10.0))
            .map_err(|error| error.to_string())?;
        for (column, header) in ["Référence", "Désignation", "Quantité"].iter().enumerate() {
            worksheet
                .write_string_with_format(0, column as u16, *header, &bold)
                .map_err(|error| error.to_string())?;
        }
        for (index, row) in rows.iter().enumerate() {
            let excel_row = (index + 1) as u32;
            worksheet
                .write_string(excel_row, 0, &row.reference)
                .and_then(|sheet| sheet.write_string(excel_row, 1, &row.designation))
                .and_then(|sheet| sheet.write_number(excel_row, 2, row.quantity as f64))
                .map_err(|error| error.to_string())?;
        }
    }
    workbook.save(path).map_err(|error| error.to_string())
}
