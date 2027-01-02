//! A model as it is published: a directory with `config.json` and the numbers,
//! bfloat16, in files of the safetensors format.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
};

use rayon::prelude::*;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::{Digest, digits::Weights};

/// Why a directory gives no model.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unfit {
    /// A file cannot be read.
    #[error("{}: {source}", path.display())]
    #[non_exhaustive]
    Unread {
        /// Which one.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// A file is not what its name says.
    #[error("{} is not as it should be: {why}", path.display())]
    #[non_exhaustive]
    Malformed {
        /// Which one.
        path: PathBuf,
        /// What is wrong with it.
        why: String,
    },
    /// The files hold no numbers of this name.
    #[error("the model has no {0}")]
    Missing(String),
    /// The model is of a kind that this crate does not compute.
    #[error("only Qwen3 models are computed so, in bfloat16: {0}")]
    Other(String),
}

/// What `config.json` says that the computation depends on.
#[derive(Debug, Deserialize)]
struct Config {
    model_type: String,
    head_dim: usize,
    num_hidden_layers: usize,
    num_key_value_heads: usize,
    rms_norm_eps: f64,
    rope_theta: f64,
    rope_scaling: Option<serde_json::Value>,
    attention_bias: serde_json::Value,
    hidden_act: String,
    max_position_embeddings: usize,
}

impl Config {
    /// As [`Files::context`] says.
    fn context(&self, head: usize, kept: usize) -> Result<usize, Unfit> {
        let other = |what: &str| Err(Unfit::Other(format!("its config.json has another {what}")));
        if self.model_type != "qwen3" {
            return other("model_type");
        }
        if (self.head_dim, self.num_key_value_heads) != (head, kept) {
            return other("head_dim or num_key_value_heads");
        }
        if (self.rms_norm_eps, self.rope_theta) != (1e-6, 1e6) {
            return other("rms_norm_eps or rope_theta");
        }
        if self.rope_scaling.is_some() || self.attention_bias != false || self.hidden_act != "silu"
        {
            return other("rope_scaling, attention_bias or hidden_act");
        }
        Ok(self.max_position_embeddings)
    }
}

/// Where a table is in a file.
#[derive(Debug, Deserialize)]
struct Entry {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [u64; 2],
}

/// A table of a file.
#[derive(Debug)]
struct Table {
    path: PathBuf,
    at: u64,
    length: usize,
    cols: usize,
}

/// The files of a model.
#[derive(Debug)]
pub(crate) struct Files {
    paths: Vec<PathBuf>,
    tables: BTreeMap<String, Table>,
    config: Config,
}

/// The bytes of a number.
const SIZE: usize = 2;
/// The bytes of a file that are hashed at once.
const PART: usize = 1 << 20;

impl Files {
    /// Those in the directory `path`.
    pub(crate) fn open(path: &Path) -> Result<Self, Unfit> {
        let configured = path.join("config.json");
        let text = std::fs::read(&configured).map_err(unread(&configured))?;
        let config = serde_json::from_slice(&text).map_err(malformed(&configured))?;
        let mut paths = std::fs::read_dir(path)
            .and_then(|all| {
                all.map(|one| Ok(one?.path()))
                    .collect::<io::Result<Vec<_>>>()
            })
            .map_err(unread(path))?;
        paths.retain(|file| file.extension().is_some_and(|end| end == "safetensors"));
        paths.sort();
        let mut tables = BTreeMap::new();
        for file in &paths {
            tables.extend(listed(file)?);
        }
        Ok(Self {
            paths,
            tables,
            config,
        })
    }

    /// How many layers the model has.
    pub(crate) const fn layers(&self) -> usize {
        self.config.num_hidden_layers
    }

    /// The most tokens of a text that the model is made for, if all else is as
    /// this crate computes it, with `kept` heads of keys and values of `head`
    /// numbers each.
    pub(crate) fn context(&self, head: usize, kept: usize) -> Result<usize, Unfit> {
        self.config.context(head, kept)
    }

    /// SHA-256 of the one file, or of those of all files in the order of their
    /// names.
    pub(crate) fn digest(&self) -> Result<Digest, Unfit> {
        let all = self
            .paths
            .par_iter()
            .map(|path| hashed(path).map_err(unread(path)))
            .collect::<Result<Vec<Digest>, Unfit>>()?;
        Ok(match *all {
            [one] => one,
            _ => Sha256::digest(all.concat()).into(),
        })
    }

    /// Whether there is a table of this name.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.tables.contains_key(name)
    }

    /// The numbers of this name.
    pub(crate) fn halves(&self, name: &str) -> Result<Halves, Unfit> {
        let table = self
            .tables
            .get(name)
            .ok_or_else(|| Unfit::Missing(name.to_owned()))?;
        let mut bytes = vec![0; table.length];
        File::open(&table.path)
            .and_then(|mut file| {
                let _at = file.seek(SeekFrom::Start(table.at))?;
                file.read_exact(&mut bytes)
            })
            .map_err(unread(&table.path))?;
        Ok(Halves {
            cols: table.cols,
            bytes,
        })
    }

    /// The matrix of this name.
    pub(crate) fn matrix(&self, name: &str) -> Result<Weights, Unfit> {
        let halves = self.halves(name)?;
        Ok(Weights::new(halves.rows(), halves.cols, |row, out| {
            halves.read(row, out);
        }))
    }

    /// The one row of this name.
    pub(crate) fn vector(&self, name: &str) -> Result<Vec<f32>, Unfit> {
        let halves = self.halves(name)?;
        let mut row = vec![0.0; halves.cols];
        halves.read(0, &mut row);
        Ok(row)
    }
}

/// SHA-256 of the file `path`.
fn hashed(path: &Path) -> io::Result<Digest> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut part = vec![0; PART];
    loop {
        let length = file.read(&mut part)?;
        if length == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(part.get(..length).unwrap_or(&part));
    }
}

/// Rows of bfloat16 numbers.
#[derive(Debug)]
pub(crate) struct Halves {
    cols: usize,
    bytes: Vec<u8>,
}

impl Halves {
    pub(crate) const fn cols(&self) -> usize {
        self.cols
    }

    pub(crate) fn rows(&self) -> usize {
        let row = self.cols.saturating_mul(SIZE);
        self.bytes.len().checked_div(row).unwrap_or(0)
    }

    /// Writes the numbers of `row` to `out`, if there is such a row.
    pub(crate) fn read(&self, row: usize, out: &mut [f32]) {
        let length = self.cols.saturating_mul(SIZE);
        let from = row.saturating_mul(length);
        let bytes = self.bytes.get(from..).unwrap_or_default();
        for (number, &half) in out.iter_mut().zip(bytes.as_chunks::<SIZE>().0) {
            // The upper half of a binary32 number.
            *number = f32::from_bits(u32::from(u16::from_le_bytes(half)) << 16);
        }
    }
}

fn unread(path: &Path) -> impl FnOnce(io::Error) -> Unfit {
    move |source| Unfit::Unread {
        path: path.to_owned(),
        source,
    }
}

fn malformed<E: ToString>(path: &Path) -> impl FnOnce(E) -> Unfit {
    move |why| Unfit::Malformed {
        path: path.to_owned(),
        why: why.to_string(),
    }
}

/// The tables that the head of the safetensors file `path` lists.
fn listed(path: &Path) -> Result<Vec<(String, Table)>, Unfit> {
    /// Far more than any model's names take: what is longer is no such file.
    const LONGEST: u64 = 1 << 27;
    let mut file = File::open(path).map_err(unread(path))?;
    let mut length = [0; 8];
    file.read_exact(&mut length).map_err(unread(path))?;
    let length = u64::from_le_bytes(length);
    if length > LONGEST {
        return Err(malformed(path)("its head has no end"));
    }
    let mut head = Vec::new();
    let _bytes = file
        .take(length)
        .read_to_end(&mut head)
        .map_err(unread(path))?;
    let all: BTreeMap<String, serde_json::Value> =
        serde_json::from_slice(&head).map_err(malformed(path))?;
    all.into_iter()
        .filter(|(name, _)| name != "__metadata__")
        .map(|(name, entry)| {
            let entry = serde_json::from_value(entry).map_err(malformed(path))?;
            let table = Table::new(path, length.saturating_add(8), &entry)
                .ok_or_else(|| malformed(path)(format!("{name} is no table of bfloat16")))?;
            Ok((name, table))
        })
        .collect()
}

impl Table {
    /// The one that `entry` tells of, in a file whose numbers start at `start`;
    /// none if it is not bfloat16, or its sizes do not agree.
    fn new(path: &Path, start: u64, entry: &Entry) -> Option<Self> {
        let (rows, cols) = match *entry.shape {
            [cols] => (1, cols),
            [rows, cols] => (rows, cols),
            _ => return None,
        };
        let [from, to] = entry.data_offsets;
        let length = usize::try_from(to.checked_sub(from)?).ok()?;
        let told = rows.checked_mul(cols)?.checked_mul(SIZE)?;
        (entry.dtype == "BF16" && length == told && cols > 0).then(|| Self {
            path: path.to_owned(),
            at: start.saturating_add(from),
            length,
            cols,
        })
    }
}
