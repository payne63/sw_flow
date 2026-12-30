use gpui_kit::*;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum NodeData {
    SolidWorksInput {
        path: PathBuf,
        file_kind: SolidWorksFileKind,
        properties: CustomProperties,
    },
    Operation {
        label: String,
        /// Files the operation applies to: one path for a single-source
        /// operation, every member path for a grouped operation.
        source_paths: Vec<PathBuf>,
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
    },
    /// Encompassing frame created by grouping a multi-selection. Members are
    /// linked through the node `container` field; the paths below are what a
    /// grouped operation applies to.
    Group {
        label: String,
        source_paths: Vec<PathBuf>,
    },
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
            Self::BomComponent { name, path, .. } => {
                if name.is_empty() {
                    path.clone()
                } else {
                    name.clone()
                }
            }
        }
    }

    /// Every file this node stands for: one path for single-file nodes, all
    /// member paths for a group. A wire dropped from the orange operations
    /// port offers the operations common to all of them.
    pub(crate) fn source_paths(&self) -> Vec<&Path> {
        match self {
            Self::SolidWorksInput { path, .. } => vec![path.as_path()],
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
            Self::Operation { .. } | Self::Group { .. } => {}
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
    Bom,
}

impl OperationKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Step => "STEP",
            Self::Dxf => "DXF",
            Self::Plans => "Plans",
            Self::Pdf => "PDF",
            Self::Print => "Impression",
            Self::Bom => "Nomenclature",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
            Self::Part => (rgb(0x315F87), rgb(0x6FA8DC)),
            Self::Assembly => (rgb(0x28634D), rgb(0x57B894)),
            Self::Drawing => (rgb(0x5D5A78), rgb(0x9189B5)),
        }
    }

    pub(crate) fn operations(self) -> &'static [OperationKind] {
        match self {
            Self::Part => &[
                OperationKind::Step,
                OperationKind::Dxf,
                OperationKind::Plans,
            ],
            Self::Drawing => &[OperationKind::Pdf, OperationKind::Dxf, OperationKind::Print],
            Self::Assembly => &[
                OperationKind::Bom,
                OperationKind::Step,
                OperationKind::Plans,
            ],
        }
    }
}
