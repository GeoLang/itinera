use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::str::FromStr;

use csv::StringRecord;
use zip::ZipArchive;
use zip::result::ZipError;

use crate::error::FeedError;

pub(crate) struct FeedArchive {
    pub feed: String,
    archive: ZipArchive<BufReader<File>>,
}

impl FeedArchive {
    pub fn open(path: &Path) -> Result<Self, FeedError> {
        let feed = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let file = File::open(path).map_err(|source| FeedError::Open {
            feed: feed.clone(),
            source,
        })?;
        let archive = ZipArchive::new(BufReader::new(file)).map_err(|source| FeedError::Zip {
            feed: feed.clone(),
            file: "the file list".to_string(),
            source,
        })?;
        Ok(Self { feed, archive })
    }

    pub fn table(&mut self, file: &'static str) -> Result<Table<'_>, FeedError> {
        let feed = self.feed.clone();
        self.optional_table(file)?
            .ok_or_else(|| FeedError::MissingFile {
                feed,
                file: file.to_string(),
            })
    }

    pub fn optional_table(&mut self, file: &'static str) -> Result<Option<Table<'_>>, FeedError> {
        let feed = self.feed.clone();
        let unpacked = match self.archive.by_name(file) {
            Ok(unpacked) => unpacked,
            Err(ZipError::FileNotFound) => return Ok(None),
            Err(source) => {
                return Err(FeedError::Zip {
                    feed,
                    file: file.to_string(),
                    source,
                });
            }
        };
        let mut reader = csv::ReaderBuilder::new()
            .buffer_capacity(1 << 16)
            .from_reader(Box::new(unpacked) as Box<dyn std::io::Read + '_>);
        let headers = reader
            .headers()
            .map_err(|source| FeedError::Csv {
                feed: feed.clone(),
                file,
                source,
            })?
            .clone();
        Ok(Some(Table {
            feed,
            file,
            reader,
            headers,
        }))
    }
}

pub(crate) struct Table<'archive> {
    feed: String,
    file: &'static str,
    reader: csv::Reader<Box<dyn std::io::Read + 'archive>>,
    headers: StringRecord,
}

#[derive(Clone, Copy)]
pub(crate) struct Column {
    name: &'static str,
    index: Option<usize>,
}

impl Column {
    pub fn absent(name: &'static str) -> Self {
        Self { name, index: None }
    }
}

impl Table<'_> {
    pub fn optional_column(&self, name: &'static str) -> Column {
        let index = self.headers.iter().position(|header| header.trim() == name);
        Column { name, index }
    }

    pub fn column(&self, name: &'static str) -> Result<Column, FeedError> {
        let column = self.optional_column(name);
        if column.index.is_none() {
            return Err(FeedError::MissingColumn {
                feed: self.feed.clone(),
                file: self.file,
                column: name,
            });
        }
        Ok(column)
    }

    pub fn for_each_row(
        mut self,
        mut read_row: impl FnMut(&Row) -> Result<(), FeedError>,
    ) -> Result<(), FeedError> {
        let mut record = StringRecord::new();
        loop {
            let has_row =
                self.reader
                    .read_record(&mut record)
                    .map_err(|source| FeedError::Csv {
                        feed: self.feed.clone(),
                        file: self.file,
                        source,
                    })?;
            if !has_row {
                return Ok(());
            }
            read_row(&Row {
                feed: &self.feed,
                file: self.file,
                record: &record,
            })?;
        }
    }
}

pub(crate) struct Row<'table> {
    feed: &'table str,
    file: &'static str,
    record: &'table StringRecord,
}

impl<'table> Row<'table> {
    pub fn error(&self, problem: String) -> FeedError {
        FeedError::Row {
            feed: self.feed.to_string(),
            file: self.file,
            line: self
                .record
                .position()
                .expect("csv sets the position of each record it reads")
                .line(),
            problem,
        }
    }

    pub fn unknown(&self, column: Column) -> FeedError {
        self.error(format!(
            "unknown {} '{}'",
            column.name,
            self.optional_text(column).unwrap_or_default()
        ))
    }

    pub fn invalid(&self, column: Column) -> FeedError {
        self.error(format!(
            "invalid {} '{}'",
            column.name,
            self.optional_text(column).unwrap_or_default()
        ))
    }

    pub fn optional_text(&self, column: Column) -> Option<&'table str> {
        let text = self.record.get(column.index?)?.trim();
        (!text.is_empty()).then_some(text)
    }

    pub fn text(&self, column: Column) -> Result<&'table str, FeedError> {
        self.optional_text(column)
            .ok_or_else(|| self.error(format!("empty {}", column.name)))
    }

    pub fn optional_number<Number: FromStr>(
        &self,
        column: Column,
    ) -> Result<Option<Number>, FeedError> {
        self.optional_text(column)
            .map(|text| text.parse().map_err(|_| self.invalid(column)))
            .transpose()
    }

    pub fn number<Number: FromStr>(&self, column: Column) -> Result<Number, FeedError> {
        self.text(column)?.parse().map_err(|_| self.invalid(column))
    }

    pub fn degrees(&self, column: Column, limit: f64) -> Result<f64, FeedError> {
        let degrees: f64 = self.number(column)?;
        if degrees.abs() <= limit {
            Ok(degrees)
        } else {
            Err(self.invalid(column))
        }
    }

    pub fn optional_distance(&self, column: Column) -> Result<Option<f32>, FeedError> {
        let distance: Option<f32> = self.optional_number(column)?;
        match distance {
            Some(distance) if !(distance >= 0.0 && distance.is_finite()) => {
                Err(self.invalid(column))
            }
            _ => Ok(distance),
        }
    }

    pub fn optional_seconds(&self, column: Column) -> Result<Option<u32>, FeedError> {
        self.optional_text(column)
            .map(|text| seconds_of(text).ok_or_else(|| self.invalid(column)))
            .transpose()
    }

    pub fn seconds(&self, column: Column) -> Result<u32, FeedError> {
        self.text(column)?;
        self.optional_seconds(column)?
            .ok_or_else(|| self.invalid(column))
    }
}

pub(crate) fn seconds_of(time: &str) -> Option<u32> {
    let mut parts = time.split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    let has_right_lengths =
        (1..=3).contains(&hours.len()) && minutes.len() == 2 && seconds.len() == 2;
    if parts.next().is_some() || !has_right_lengths {
        return None;
    }
    let number = |digits: &str| -> Option<u32> {
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()
    };
    let (hours, minutes, seconds) = (number(hours)?, number(minutes)?, number(seconds)?);
    (minutes < 60 && seconds < 60).then_some(hours * 3600 + minutes * 60 + seconds)
}
