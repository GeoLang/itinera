use serde::Serialize;
use serde::de::DeserializeOwned;

pub struct SavedFile {
    pub magic: &'static str,
    pub rebuild_command: &'static str,
}

#[derive(Debug, thiserror::Error)]
pub enum SavedFileError {
    #[error(
        "the file does not start with {magic:?}: it was written by an itinera older than \
         this format or is a different kind of file, rebuild it with `{rebuild_command}`"
    )]
    UnknownFormat {
        magic: &'static str,
        rebuild_command: &'static str,
    },
    #[error("the file starts with {magic:?} but its contents do not decode: {source}")]
    Corrupt {
        magic: &'static str,
        source: postcard::Error,
    },
}

impl SavedFile {
    pub fn encode<T: Serialize>(&self, value: &T) -> Vec<u8> {
        postcard::to_extend(value, self.magic.as_bytes().to_vec())
            .expect("postcard serializes every itinera type")
    }

    pub fn decode<T: DeserializeOwned>(&self, data: &[u8]) -> Result<T, SavedFileError> {
        let Some(contents) = data.strip_prefix(self.magic.as_bytes()) else {
            return Err(SavedFileError::UnknownFormat {
                magic: self.magic,
                rebuild_command: self.rebuild_command,
            });
        };
        postcard::from_bytes(contents).map_err(|source| SavedFileError::Corrupt {
            magic: self.magic,
            source,
        })
    }
}
