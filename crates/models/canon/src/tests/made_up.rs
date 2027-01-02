//! Writes a small model of numbers that are noise, as real ones are published.

use std::{collections::BTreeMap, fs, sync::Arc};

use sha2::{Digest as _, Sha256};

use crate::{Model, Unfit};

/// The numbers of a table, by row.
#[derive(Debug, Clone)]
pub(super) struct Table {
    rows: usize,
    cols: usize,
    /// The bits of each.
    halves: Vec<u16>,
}

impl Table {
    /// Noise of about `1 / scale`, or about one.
    fn noise(name: &str, [rows, cols]: [usize; 2], middle: f32) -> Self {
        let hash = Sha256::digest(name);
        let mut state = u64::from_le_bytes(hash[..8].try_into().unwrap());
        let halves = (0..rows * cols).map(|_| {
            // Knuth's multiplier; the high bits are the good ones.
            state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            let [.., a, b] = state.to_le_bytes();
            let noise = f32::from(i16::from_le_bytes([a, b])) / 32_768.0;
            let [high, low, ..] = (middle + noise * 0.5).to_bits().to_be_bytes();
            u16::from_be_bytes([high, low])
        });
        Self {
            rows,
            cols,
            halves: halves.collect(),
        }
    }

    /// How many rows and columns it has.
    pub(super) const fn shape(&self) -> (usize, usize) {
        (self.rows, self.cols)
    }

    pub(super) fn at(&self, row: usize, col: usize) -> f64 {
        let bits = self.halves[row * self.cols + col];
        f64::from(f32::from_bits(u32::from(bits) << 16))
    }
}

pub(super) struct MadeUp {
    config: BTreeMap<String, serde_json::Value>,
    tables: BTreeMap<String, Table>,
    kind: String,
    cut: usize,
    files: usize,
}

impl MadeUp {
    const HEAD: &str = "lm_head.weight";
    pub(super) const VOCABULARY: u32 = 300;
    pub(super) const HIDDEN: usize = 48;
    pub(super) const LAYERS: usize = 2;
    /// Two for each head of keys and values.
    pub(super) const HEADS: usize = 16;

    /// With `inner` numbers of a token within the second half of a layer.
    pub(super) fn new(inner: usize) -> Self {
        const HEAD: usize = 128;
        let (hidden, heads) = (Self::HIDDEN, Self::HEADS * HEAD);
        let mut shapes = vec![
            ("model.embed_tokens.weight".to_owned(), [300, hidden]),
            ("model.norm.weight".to_owned(), [1, hidden]),
        ];
        for layer in 0..Self::LAYERS {
            let parts = [
                ("self_attn.q_proj", [heads, hidden]),
                ("self_attn.k_proj", [8 * HEAD, hidden]),
                ("self_attn.v_proj", [8 * HEAD, hidden]),
                ("self_attn.o_proj", [hidden, heads]),
                ("self_attn.q_norm", [1, HEAD]),
                ("self_attn.k_norm", [1, HEAD]),
                ("input_layernorm", [1, hidden]),
                ("post_attention_layernorm", [1, hidden]),
                ("mlp.gate_proj", [inner, hidden]),
                ("mlp.up_proj", [inner, hidden]),
                ("mlp.down_proj", [hidden, inner]),
            ];
            shapes.extend(
                parts.map(|(name, shape)| (format!("model.layers.{layer}.{name}.weight"), shape)),
            );
        }
        let tables = shapes.into_iter().map(|(name, shape)| {
            let middle = if name.contains("norm") { 1.0 } else { 0.0 };
            let table = Table::noise(&name, shape, middle);
            (name, table)
        });
        let config = serde_json::json!({
            "model_type": "qwen3",
            "head_dim": HEAD,
            "num_hidden_layers": Self::LAYERS,
            "num_key_value_heads": 8,
            "rms_norm_eps": 1e-6,
            "rope_theta": 1_000_000,
            "rope_scaling": null,
            "attention_bias": false,
            "hidden_act": "silu",
            "max_position_embeddings": 200,
        });
        Self {
            config: serde_json::from_value(config).unwrap(),
            tables: tables.collect(),
            kind: "BF16".to_owned(),
            cut: 0,
            files: 1,
        }
    }

    pub(super) fn open(&self) -> Result<Arc<Model>, Unfit> {
        Model::open(self.written().path()).map(Arc::new)
    }

    /// Its `config.json`.
    pub(super) fn config(&self) -> Vec<u8> {
        serde_json::to_vec(&self.config).unwrap()
    }

    /// A directory with its files.
    fn written(&self) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.json"), self.config()).unwrap();
        let each = self.tables.len().div_ceil(self.files);
        for (at, tables) in self
            .tables
            .iter()
            .collect::<Vec<_>>()
            .chunks(each)
            .enumerate()
        {
            fs::write(dir.path().join(Self::file(at)), self.file_of(tables)).unwrap();
        }
        dir
    }

    /// The name of the file `at` a place among them.
    fn file(at: usize) -> String {
        format!("model-{at}.safetensors")
    }

    /// What the file of `tables` holds.
    fn file_of(&self, tables: &[(&String, &Table)]) -> Vec<u8> {
        let (mut head, mut numbers) = (serde_json::Map::new(), Vec::new());
        let _before = head.insert(
            "__metadata__".to_owned(),
            serde_json::json!({"format": "pt"}),
        );
        for &(name, table) in tables {
            let from = numbers.len();
            numbers.extend(table.halves.iter().flat_map(|half| half.to_le_bytes()));
            let shape = if table.rows == 1 {
                vec![table.cols]
            } else {
                vec![table.rows, table.cols]
            };
            let entry = serde_json::json!({
                "dtype": self.kind, "shape": shape, "data_offsets": [from, numbers.len()],
            });
            assert!(head.insert(name.to_owned(), entry).is_none());
        }
        let head = serde_json::to_vec(&head).unwrap();
        let length = u64::try_from(head.len()).unwrap().to_le_bytes();
        let mut file = [&length[..], &head, &numbers].concat();
        file.truncate(file.len() - self.cut);
        file
    }

    /// SHA-256 of each of its files.
    pub(super) fn hashes(&self) -> Vec<[u8; 32]> {
        let dir = self.written();
        let hash = |at| Sha256::digest(fs::read(dir.path().join(Self::file(at))).unwrap());
        (0..self.files).map(|at| hash(at).into()).collect()
    }

    /// Writes its tables to so many `files`.
    pub(super) const fn split(&mut self, files: usize) {
        self.files = files;
    }

    /// Gives it a matrix of its own for the logits.
    pub(super) fn part(&mut self) {
        let head = Table::noise("lm_head", [300, Self::HIDDEN], 0.0);
        assert!(self.tables.insert(Self::HEAD.to_owned(), head).is_none());
    }

    /// The matrix for the logits.
    pub(super) fn head(&self) -> &Table {
        let own = self.tables.get(Self::HEAD);
        own.unwrap_or_else(|| self.table("model.embed_tokens.weight"))
    }

    pub(super) fn configure(&mut self, name: &str, value: &str) {
        let _before = self
            .config
            .insert(name.to_owned(), serde_json::from_str(value).unwrap());
    }

    /// The table of this name.
    pub(super) fn table(&self, name: &str) -> &Table {
        &self.tables[name]
    }

    pub(super) fn names(&self) -> Vec<String> {
        self.tables.keys().cloned().collect()
    }

    pub(super) fn remove(&mut self, name: &str) {
        assert!(self.tables.remove(name).is_some());
    }

    /// Gives a table another column.
    pub(super) fn widen(&mut self, name: &str) {
        let table = self.tables.get_mut(name).unwrap();
        *table = Table::noise(name, [table.rows, table.cols + 1], 0.0);
    }

    /// Leaves out the last `bytes` of the file.
    pub(super) fn cut(&mut self, bytes: usize) {
        self.cut = bytes;
    }

    /// Says that the numbers are of another `kind`.
    pub(super) fn kind(&mut self, kind: &str) {
        kind.clone_into(&mut self.kind);
    }
}

impl Default for MadeUp {
    fn default() -> Self {
        Self::new(80)
    }
}
