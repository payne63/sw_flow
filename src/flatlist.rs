//! Flat parts list ("Extraction à plat"): an Excel workbook built purely
//! from the graph nodes — no SolidWorks automation involved.
//!
//! Every item in scope — parts, sub-assemblies and assembly inputs —
//! contributes its reference (code), designation and quantity; rows are
//! grouped by reference and the quantities are summed, so each reference
//! appears exactly once. The extraction scopes its rows to the operation's
//! source subtree (the assembly or group it was wired from), not the whole
//! graph.

use crate::node_data::{NodeData, SolidWorksFileKind, description, part_number};
use jellyflow::Node;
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

/// Collect the flat parts list from an explicit node subset: the extraction
/// scopes its rows to the operation's source subtree (the assembly or group
/// it was wired from), never the whole graph. Every BOM component (parts and
/// sub-assemblies) plus each assembly input node contributes a row, grouped
/// by reference with quantities summed, sorted by reference. Assembly inputs
/// count once each.
pub(crate) fn collect_flat_part_rows_from<'a>(
    nodes: impl IntoIterator<Item = &'a Node<NodeData>>,
) -> Vec<FlatPartRow> {
    let mut rows: BTreeMap<String, FlatPartRow> = BTreeMap::new();
    for node in nodes {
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
