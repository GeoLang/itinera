use thiserror::Error;

/// Errors during OSM import.
#[derive(Debug, Error)]
pub enum OsmError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("XML parse error: {0}")]
    XmlParse(#[from] quick_xml::Error),

    #[error("no valid {name} attribute in <{tag}>")]
    InvalidAttribute { name: String, tag: String },

    #[error("the OSM file has no roads that can be imported")]
    NoRoads,
}
