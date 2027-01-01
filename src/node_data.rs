use gpui_kit::*;
use gpui_kit::assets::IconName;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use sw_file_direct_acces::SheetMetalInfo;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum NodeData {
    SolidWorksInput {
        path: PathBuf,
        file_kind: SolidWorksFileKind,
        properties: CustomProperties,
        /// Sheet-metal facts, filled in once the file has been read.
        sheet_metal: SheetMetalInfo,
    },
    Operation {
        label: String,
        /// Files the operation applies to: one path for a single-source
        /// operation, every member path for a grouped operation, the source
        /// node's whole branch lineage for an orange (node + children) one.
        source_paths: Vec<PathBuf>,
        /// True when the operation was created from the orange connector: it
        /// covers the source node and all its children, and the node card
        /// wears the orange palette instead of the purple one.
        include_children: bool,
        /// Printer picked in the node's A4-A3 combobox for a Print operation
        /// (None until the user chooses one). Only meaningful on Print nodes.
        #[serde(default)]
        printer_a4_a3: Option<String>,
        /// Printer picked in the node's A2-A1-A0 combobox for a Print
        /// operation (None until the user chooses one).
        #[serde(default)]
        printer_a2_a0: Option<String>,
    },
    BomComponent {
        name: String,
        path: String,
        file_path: Option<String>,
        is_assembly: bool,
        suppressed: bool,
        hidden: bool,
        /// Number of identical sibling instances grouped into this node at
        /// its level of the tree (1 when nothing was merged).
        quantity: u32,
        properties: CustomProperties,
        /// Sheet-metal facts of the component document, loaded with its
        /// custom properties during the assembly walk.
        sheet_metal: SheetMetalInfo,
    },
    /// Encompassing frame created by grouping a multi-selection. Members are
    /// linked through the node `container` field; the paths below are what a
    /// grouped operation applies to.
    Group {
        label: String,
        source_paths: Vec<PathBuf>,
    },
    /// Drawing (plan) node attached by the Plans operation: the `.slddrw`
    /// file sharing a source file's name, found in the same directory.
    Plan {
        path: PathBuf,
    },
}

/// Purple header and accent shared by operation cards, their Process button
/// and the dedicated operation ports on source nodes.
pub(crate) fn operation_colors() -> (Rgba, Rgba) {
    (rgb(0x58347E), rgb(0xB07AFF))
}

/// Orange palette of the operation nodes created from the orange connector
/// (source node + all children): dark orange header, orange accent — the
/// color of the orange connector dot itself.
pub(crate) fn operation_orange_colors() -> (Rgba, Rgba) {
    (rgb(0x7A3E12), rgb(0xE67E22))
}

/// Amber header and yellow accent shared by plan cards, the junction dot of
/// the Plans operation node and the branch wires that link the operation to
/// its plans.
pub(crate) fn plan_colors() -> (Rgba, Rgba) {
    (rgb(0x7A5C10), rgb(0xF2C94C))
}

pub(crate) type CustomProperties = std::collections::BTreeMap<String, Option<String>>;

impl NodeData {
    pub(crate) fn input(path: PathBuf) -> Self {
        let file_kind =
            SolidWorksFileKind::from_path(&path).expect("only SolidWorks files are imported");
        Self::SolidWorksInput {
            path,
            file_kind,
            properties: CustomProperties::new(),
            sheet_metal: SheetMetalInfo::default(),
        }
    }

    pub(crate) fn display_name(&self) -> String {
        match self {
            Self::SolidWorksInput { path, .. } => path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Fichier SolidWorks")
                .to_owned(),
            Self::Operation { label, .. } | Self::Group { label, .. } => label.clone(),
            Self::Plan { path } => path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Plan")
                .to_owned(),
            Self::BomComponent { name, path, .. } => {
                if name.is_empty() {
                    path.clone()
                } else {
                    name.clone()
                }
            }
        }
    }

    /// True when this node is an assembly: a file node of kind Assembly or
    /// a BOM sub-assembly. The wire-drop menu uses it to offer the
    /// multi-DXF export on the orange connector of assemblies only.
    pub(crate) fn is_assembly_node(&self) -> bool {
        match self {
            Self::SolidWorksInput { file_kind, .. } => {
                matches!(file_kind, SolidWorksFileKind::Assembly)
            }
            Self::BomComponent { is_assembly, .. } => *is_assembly,
            Self::Operation { .. } | Self::Group { .. } | Self::Plan { .. } => false,
        }
    }

    /// Header and accent colors from the Jellyflow shader demo. The outer
    /// card is dark for every category; these colors paint its header, badges
    /// and connection dots.
    pub(crate) fn colors(&self) -> (Rgba, Rgba) {
        match self {
            Self::SolidWorksInput { file_kind, .. } => file_kind.colors(),
            Self::BomComponent { is_assembly, .. } => {
                if *is_assembly {
                    SolidWorksFileKind::Assembly.colors()
                } else {
                    SolidWorksFileKind::Part.colors()
                }
            }
            Self::Operation { include_children, .. } => {
                if *include_children {
                    operation_orange_colors()
                } else {
                    operation_colors()
                }
            }
            Self::Group { .. } => (rgb(0x2C384C), rgb(0x6886B0)),
            Self::Plan { .. } => plan_colors(),
        }
    }

    /// Every file this node stands for: one path for single-file nodes, all
    /// member paths for a group. A wire dropped from an operations port
    /// offers the operations common to all of them.
    pub(crate) fn source_paths(&self) -> Vec<&Path> {
        match self {
            Self::SolidWorksInput { path, .. } => vec![path.as_path()],
            Self::Plan { path } => vec![path.as_path()],
            Self::Operation { source_paths, .. } | Self::Group { source_paths, .. } => {
                source_paths.iter().map(PathBuf::as_path).collect()
            }
            // The instance path is not a real file: only the document path
            // lets a wire dropped on empty canvas offer the file operations.
            Self::BomComponent { file_path, .. } => {
                file_path.as_deref().map(Path::new).into_iter().collect()
            }
        }
    }

    /// File path this node can open in SolidWorks: file nodes (parts,
    /// assemblies, drawings, attached plans) with a real document path. BOM
    /// components without a resolved document path, operation and group
    /// nodes have none — the selection bar's open action stays disabled
    /// there.
    pub(crate) fn openable_file_path(&self) -> Option<&Path> {
        match self {
            Self::SolidWorksInput { path, .. } | Self::Plan { path } => Some(path.as_path()),
            Self::BomComponent {
                file_path: Some(path),
                ..
            } => Some(Path::new(path)),
            _ => None,
        }
    }

    /// Assembly file path this node can reload its children from: an
    /// assembly file node or a BOM sub-assembly with a resolved document
    /// path. Everything else has no reloadable children.
    pub(crate) fn reloadable_assembly_path(&self) -> Option<&Path> {
        match self {
            Self::SolidWorksInput {
                path,
                file_kind: SolidWorksFileKind::Assembly,
                ..
            } => Some(path.as_path()),
            Self::BomComponent {
                is_assembly: true,
                file_path: Some(path),
                ..
            } => Some(Path::new(path)),
            _ => None,
        }
    }

    pub(crate) fn set_properties(&mut self, properties: CustomProperties) {
        match self {
            Self::SolidWorksInput {
                properties: current,
                ..
            }
            | Self::BomComponent {
                properties: current,
                ..
            } => *current = properties,
            Self::Operation { .. } | Self::Group { .. } | Self::Plan { .. } => {}
        }
    }

    pub(crate) fn set_sheet_metal(&mut self, sheet_metal: SheetMetalInfo) {
        match self {
            Self::SolidWorksInput {
                sheet_metal: current,
                ..
            }
            | Self::BomComponent {
                sheet_metal: current,
                ..
            } => *current = sheet_metal,
            Self::Operation { .. } | Self::Group { .. } | Self::Plan { .. } => {}
        }
    }

    /// True when the node stands for a sheet-metal part.
    pub(crate) fn is_sheet_metal(&self) -> bool {
        match self {
            Self::SolidWorksInput { sheet_metal, .. } | Self::BomComponent { sheet_metal, .. } => {
                sheet_metal.is_sheet_metal
            }
            Self::Operation { .. } | Self::Group { .. } | Self::Plan { .. } => false,
        }
    }

    /// Bottom-left card label of a BOM component node: sub-assemblies are
    /// "Sous-ensemble", sheet-metal parts "Tôle", other parts "Pièce".
    pub(crate) fn component_kind_label(is_assembly: bool, is_sheet_metal: bool) -> &'static str {
        if is_assembly {
            "Sous-ensemble"
        } else if is_sheet_metal {
            "Tôle"
        } else {
            "Pièce"
        }
    }
}

fn property_value<'a>(properties: &'a CustomProperties, names: &[&str]) -> Option<&'a str> {
    properties.iter().find_map(|(name, value)| {
        let normalized = name.to_ascii_lowercase();
        if names
            .iter()
            .any(|candidate| normalized == candidate.to_ascii_lowercase())
        {
            value.as_deref().filter(|value| !value.trim().is_empty())
        } else {
            None
        }
    })
}

pub(crate) fn part_number(properties: &CustomProperties, path: &Path) -> String {
    property_value(
        properties,
        &[
            "Part Number",
            "PartNumber",
            "Numéro de pièce",
            "Numero de piece",
            "N° de pièce",
            "N° de piece",
            "Référence",
            "Reference",
            "Reference Number",
            "Designation",
        ],
    )
    .map(str::to_owned)
    .unwrap_or_else(|| {
        path.file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Fichier SolidWorks")
            .to_owned()
    })
}

pub(crate) fn description(properties: &CustomProperties) -> String {
    property_value(
        properties,
        &[
            "Description",
            "Description Piece",
            "Description Pièce",
            "Title",
            "Titre",
        ],
    )
    .unwrap_or("Description non renseignée")
    .to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OperationKind {
    Step,
    Dxf,
    Plans,
    Pdf,
    Print,
    /// Flat-pattern DXF export of an assembly's sheet-metal parts, into the
    /// `dxf auto` folder next to the assembly file (SolidWorks automation).
    DxfCreation,
    /// Flat parts list: an Excel workbook built from the graph nodes alone,
    /// one row per item reference (parts, sub-assemblies, main assembly)
    /// with quantities summed across all assemblies on screen.
    FlatListCreation,
    /// Missing-plans list: an Excel workbook of the parts and assemblies in
    /// a Plans operation's source scope that have no drawing (.slddrw)
    /// sharing their name on disk. Offered on the Plans node's orange
    /// connector only.
    MissingPlans,
}

impl OperationKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Step => "Creation STEP",
            Self::Dxf => "DXF",
            Self::Plans => "Recherche des plans",
            Self::Pdf => "PDF",
            Self::Print => "Impression Plans",
            Self::DxfCreation => "Creation des DXF",
            Self::FlatListCreation => "Creation Liste à plat",
            Self::MissingPlans => "Liste des plans manquant",
        }
    }

    /// Lucide icon shown beside the operation's entry in the creation menu —
    /// the direct equivalent of the UTF-8 glyphs chosen with the user.
    /// Presentational only: the label stored on the created node stays
    /// clean, so Process dispatch keeps matching it.
    pub(crate) fn icon(self) -> IconName {
        match self {
            Self::Step => IconName::Box,
            Self::Dxf | Self::DxfCreation => IconName::Pencil,
            Self::Plans => IconName::Search,
            Self::Pdf => IconName::FileText,
            Self::Print => IconName::Printer,
            Self::FlatListCreation => IconName::List,
            Self::MissingPlans => IconName::FileX,
        }
    }

    /// Every label that maps back to this kind when Process is clicked. The
    /// DXF menu label varies with the source (a lone tôle exports one DXF, an
    /// assembly one per component), and older saved graphs may carry previous
    /// labels ("Creation Dxf", the former "Plans").
    fn matches_label(self, label: &str) -> bool {
        match self {
            Self::DxfCreation => matches!(
                label,
                "Creation des DXF" | "Creation DXF unique" | "Creation Dxf"
            ),
            // Renamed menu entry: graphs saved under the former "Plans"
            // label must still recover their kind (Process dispatch, orange
            // connector and green junction dot identification).
            Self::Plans => matches!(label, "Recherche des plans" | "Plans"),
            _ => self.label() == label,
        }
    }

    /// The kind behind an operation node's stored label.
    pub(crate) fn from_label(label: &str) -> Option<Self> {
        [
            Self::Step,
            Self::Dxf,
            Self::Plans,
            Self::Pdf,
            Self::Print,
            Self::DxfCreation,
            Self::FlatListCreation,
            Self::MissingPlans,
        ]
        .into_iter()
        .find(|kind| kind.matches_label(label))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SolidWorksFileKind {
    Part,
    Drawing,
    Assembly,
}

impl SolidWorksFileKind {
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
        match path
            .extension()
            .and_then(|extension| extension.to_str())?
            .to_ascii_lowercase()
            .as_str()
        {
            "sldprt" => Some(Self::Part),
            "slddrw" => Some(Self::Drawing),
            "sldasm" => Some(Self::Assembly),
            _ => None,
        }
    }

    pub(crate) fn colors(self) -> (Rgba, Rgba) {
        match self {
            Self::Part => (rgb(0x244E6C), rgb(0x42C6F8)),
            Self::Assembly => (rgb(0x22604A), rgb(0x4CDE86)),
            Self::Drawing => (rgb(0x702E4A), rgb(0xF66694)),
        }
    }

    pub(crate) fn operations(self) -> &'static [OperationKind] {
        match self {
            // A plain part cannot produce a flat-pattern DXF: no DXF entry.
            // A sheet-metal part (tôle) gets its single-DXF entry from the
            // wire-drop menu, which knows the node's sheet-metal flag.
            Self::Part => &[OperationKind::Step, OperationKind::Plans],
            Self::Drawing => &[OperationKind::Pdf, OperationKind::Dxf, OperationKind::Print],
            // The flat parts list and the multi-DXF export are not
            // per-file-kind operations: they run on the source's children,
            // so the wire-drop menu offers them on the orange connector
            // (source node + children) only.
            Self::Assembly => &[OperationKind::Step, OperationKind::Plans],
        }
    }
}

/// Title of a group frame, from its distinct member file count:
/// "Groupe de 1 fichier", "Groupe de 3 fichiers".
pub(crate) fn group_title(file_count: usize) -> String {
    format!(
        "Groupe de {} fichier{}",
        file_count,
        if file_count > 1 { "s" } else { "" }
    )
}
