//! The model on a GPU: which step runs on what, in which order.

#[cfg(target_os = "macos")]
mod apple;
mod device;
#[cfg(feature = "emulated")]
mod emulated;
#[cfg(feature = "nvidia")]
mod nvidia;
mod step;
#[cfg(any(test, feature = "nvidia"))]
mod tiles;

use std::{fmt, sync::Arc};

#[cfg(target_os = "macos")]
pub use apple::Apple;
#[cfg(feature = "emulated")]
pub use emulated::Emulated;
#[cfg(feature = "nvidia")]
pub use nvidia::Nvidia;

use self::{
    device::{Device, bytes, holding},
    step::{Step, Work, number},
};
use super::{Engine, Failed, Part, Place};
use crate::{
    Digest, Model, Sampling, Token,
    digits::Weights,
    model::{HEAD, KEPT, LEAF, tree},
};

/// Computes a model on a GPU.
pub struct Gpu<D: Device> {
    device: D,
    model: Arc<Model>,
    shape: Shape,
    layers: Vec<Layer<D::Buffer>>,
    norm: D::Buffer,
    head: Matrix<D::Buffer>,
    angles: D::Buffer,
    room: Room<D::Buffer>,
    /// How many tokens were read at each place.
    lengths: Vec<usize>,
}

/// How large everything is.
#[derive(Debug, Clone, Copy)]
struct Shape {
    /// The numbers of a token between layers.
    hidden: usize,
    /// The numbers of a token within the second half of a layer.
    inner: usize,
    /// The heads of queries.
    heads: usize,
    vocabulary: usize,
    /// The most tokens of a text.
    context: usize,
    places: usize,
    layers: usize,
}

struct Matrix<B> {
    rows: usize,
    cols: usize,
    digits: B,
    exponents: B,
}

struct Layer<B> {
    queries: Matrix<B>,
    keys: Matrix<B>,
    values: Matrix<B>,
    out: Matrix<B>,
    gate: Matrix<B>,
    up: Matrix<B>,
    down: Matrix<B>,
    before: B,
    between: B,
    query_norm: B,
    key_norm: B,
    kept: [Kept<B>; 2],
}

/// The keys or the values of a layer, of each text in turn.
struct Kept<B> {
    numbers: B,
    exponents: B,
}

/// Rows of heads on their way.
struct Rows<B> {
    raw: B,
    factors: B,
    normed: B,
    turned: B,
    exponents: B,
}

/// Room for what passes between steps. Queries, keys and values have their own,
/// so that the steps on them can be done side by side.
struct Room<B> {
    x: B,
    /// What a matrix is multiplied with, and how it comes to be.
    normed: B,
    factors: B,
    exponents: B,
    digits: B,
    queries: Rows<B>,
    keys: Rows<B>,
    values: Rows<B>,
    whole: B,
    scores: B,
    highest: B,
    shares: B,
    sums: B,
    tops: B,
    weights: B,
    up: B,
    out: B,
    logits: B,
    /// For each token of a batch, its text and its position.
    places: B,
    wanted: B,
    asked: B,
    chosen: B,
    leaves: B,
}

/// A token that is read, and how the one after it is picked, if it is.
struct Read {
    part: usize,
    token: Token,
    text: usize,
    position: usize,
    picks: Option<Sampling>,
}

/// A batch of tokens of any texts.
#[derive(Clone, Copy)]
struct Batch {
    tokens: usize,
    /// The most tokens that any of them sees.
    seen: usize,
}

impl Shape {
    fn new<D: Device>(model: &Model, places: usize, context: usize) -> Result<Self, Failed> {
        let none = || Failed::new("the model has no layer".to_owned());
        let first = model.layers().next().ok_or_else(none)?;
        let [(queries, _), .., (_, inner)] =
            first.matrices(|matrix| (matrix.rows(), matrix.cols()));
        let shape = Self {
            hidden: model.width(),
            inner,
            heads: queries.checked_div(HEAD).unwrap_or(0),
            vocabulary: model.vocabulary(),
            context: context.min(model.context()),
            places,
            layers: model.layers().len(),
        };
        // What a GPU counts with 32 bits.
        let rows = bytes(&[D::BATCH, shape.heads])?;
        for most in [
            bytes(&[rows, HEAD.max(shape.context)])?,
            bytes(&[D::BATCH, shape.vocabulary.max(shape.widest())])?,
            bytes(&[places, KEPT, shape.context])?,
            bytes(&[shape.layers, KEPT, 2, shape.context])?,
        ] {
            if u32::try_from(most).is_err() {
                return Err(Failed::new("a GPU cannot count so far".to_owned()));
            }
        }
        Ok(shape)
    }

    /// The most numbers of a token that a matrix takes or gives, but for the
    /// logits.
    fn widest(&self) -> usize {
        let heads = self.heads.saturating_mul(HEAD);
        self.inner.max(self.hidden).max(heads)
    }
}

impl<B> Matrix<B> {
    fn new<D: Device<Buffer = B>>(device: &D, weights: &Weights) -> Result<Self, Failed> {
        let exponents = weights.exponents().iter();
        Ok(Self {
            rows: weights.rows(),
            cols: weights.cols(),
            digits: device.digits(weights.planes(), weights.cols())?,
            exponents: holding(device, exponents.map(|exponent| exponent.cast_unsigned()))?,
        })
    }
}

impl<B> Kept<B> {
    fn new<D: Device<Buffer = B>>(device: &D, shape: &Shape) -> Result<Self, Failed> {
        let rows = bytes(&[shape.places, KEPT, shape.context, 4])?;
        Ok(Self {
            numbers: device.room(bytes(&[rows, HEAD])?)?,
            exponents: device.room(rows)?,
        })
    }

    /// The steps that keep `rows` rows of heads, each where `places` says that
    /// its token is.
    fn keep<'a>(
        &'a self,
        [numbers, exponents, places]: [&'a B; 3],
        (context, rows): (usize, usize),
    ) -> [Work<'a, B>; 2] {
        let sizes = [KEPT, HEAD, context];
        let to = [numbers, exponents, &self.numbers, places];
        let powers = [exponents, &self.exponents, places];
        [
            Work::new(Step::Keep, &to, &sizes, rows.saturating_mul(HEAD)),
            Work::new(Step::KeepExponent, &powers, &sizes, rows),
        ]
    }
}

impl<B> Rows<B> {
    fn new<D: Device<Buffer = B>>(device: &D, rows: usize) -> Result<Self, Failed> {
        let numbers = || device.room(bytes(&[rows, HEAD, 4])?);
        Ok(Self {
            raw: numbers()?,
            factors: device.room(bytes(&[rows, 8])?)?,
            normed: numbers()?,
            turned: numbers()?,
            exponents: device.room(bytes(&[rows, 4])?)?,
        })
    }
}

impl<B> Room<B> {
    fn new<D: Device<Buffer = B>>(device: &D, shape: &Shape) -> Result<Self, Failed> {
        let rows = bytes(&[D::BATCH, shape.heads])?;
        let room = |sizes: &[usize]| device.room(bytes(sizes)?);
        let wide = || room(&[D::BATCH, shape.widest(), 4]);
        let leaves = bytes(&[shape.layers, KEPT, 2, shape.context.div_ceil(LEAF)])?;
        Ok(Self {
            x: wide()?,
            normed: wide()?,
            factors: room(&[D::BATCH, 8])?,
            exponents: room(&[D::BATCH, 4])?,
            digits: room(&[D::BATCH, shape.widest(), 3, D::DIGIT])?,
            queries: Rows::new(device, rows)?,
            keys: Rows::new(device, rows)?,
            values: Rows::new(device, rows)?,
            whole: room(&[rows, HEAD, 4])?,
            scores: room(&[rows, shape.context, 4])?,
            highest: room(&[rows, 4])?,
            shares: room(&[rows, shape.context, 8])?,
            sums: room(&[rows, 8])?,
            tops: room(&[rows, 4])?,
            weights: room(&[rows, shape.context, 4])?,
            up: wide()?,
            out: wide()?,
            logits: room(&[D::BATCH, shape.vocabulary, 4])?,
            places: room(&[D::BATCH, 2, 4])?,
            wanted: room(&[D::BATCH, 4])?,
            asked: room(&[D::BATCH, Sampling::WORDS, 4])?,
            chosen: room(&[D::BATCH, 4])?,
            leaves: room(&[leaves, size_of::<Digest>()])?,
        })
    }
}

impl<B> Layer<B> {
    fn new<D: Device<Buffer = B>>(
        device: &D,
        layer: &crate::model::Layer,
        shape: &Shape,
    ) -> Result<Self, Failed> {
        let norm = |factors: &[f32]| holding(device, factors.iter().map(|x| x.to_bits()));
        let [queries, keys, values, out, gate, up, down] =
            layer.matrices(|weights| Matrix::new(device, weights));
        let [before, between, query_norm, key_norm] = layer.norms();
        Ok(Self {
            queries: queries?,
            keys: keys?,
            values: values?,
            out: out?,
            gate: gate?,
            up: up?,
            down: down?,
            before: norm(before)?,
            between: norm(between)?,
            query_norm: norm(query_norm)?,
            key_norm: norm(key_norm)?,
            kept: [Kept::new(device, shape)?, Kept::new(device, shape)?],
        })
    }
}

impl<D: Device> Gpu<D> {
    /// With `places` places for texts of up to `context` tokens each.
    fn with(device: D, model: Arc<Model>, places: usize, context: usize) -> Result<Self, Failed> {
        let shape = Shape::new::<D>(&model, places, context)?;
        let bits = |numbers: &[f32]| holding(&device, numbers.iter().map(|x| x.to_bits()));
        let (norm, head) = model.last(|norm, head| (bits(norm), Matrix::new(&device, head)));
        Ok(Self {
            layers: model
                .layers()
                .map(|layer| Layer::new(&device, layer, &shape))
                .collect::<Result<_, _>>()?,
            norm: norm?,
            head: head?,
            angles: bits(&model.turns(shape.context))?,
            room: Room::new(&device, &shape)?,
            lengths: vec![0; places],
            shape,
            model,
            device,
        })
    }

    /// Does one step, for which all before it are done.
    fn run(
        &self,
        step: Step,
        buffers: &[&D::Buffer],
        numbers: &[usize],
        count: usize,
    ) -> Result<(), Failed> {
        self.device
            .run(1, &[Work::new(step, buffers, numbers, count)])
    }

    /// The steps that make `rows` rows of `cols` numbers the input of matrices.
    fn inputs<'a>(
        &'a self,
        from: &'a D::Buffer,
        rows: usize,
        cols: usize,
    ) -> [Work<'a, D::Buffer>; 2] {
        let Room {
            exponents, digits, ..
        } = &self.room;
        let all = rows.saturating_mul(cols);
        [
            Work::new(Step::Measure, &[from, exponents], &[cols], rows),
            Work::new(Step::Split, &[from, exponents, digits], &[cols], all),
        ]
    }

    /// Makes `tokens` rows, brought to a mean square of one, the input of
    /// matrices, after the steps `first`.
    fn normed<'a>(
        &'a self,
        first: Option<Work<'a, D::Buffer>>,
        from: &'a D::Buffer,
        norm: &'a D::Buffer,
        tokens: usize,
    ) -> Result<(), Failed> {
        let Room {
            normed, factors, ..
        } = &self.room;
        let hidden = self.shape.hidden;
        let all = tokens.saturating_mul(hidden);
        let scaled = [from, factors, norm, normed];
        let steps = first
            .into_iter()
            .chain([
                Work::new(Step::NormFactor, &[from, factors], &[hidden], tokens),
                Work::new(Step::NormApply, &scaled, &[hidden], all),
            ])
            .chain(self.inputs(normed, tokens, hidden));
        self.device.run(tokens, &steps.collect::<Vec<_>>())
    }

    /// Multiplies a matrix with the input of each of `tokens`.
    fn multiply(
        &self,
        matrix: &Matrix<D::Buffer>,
        tokens: usize,
        out: &D::Buffer,
    ) -> Result<(), Failed> {
        let Room {
            exponents, digits, ..
        } = &self.room;
        let buffers = [&matrix.digits, &matrix.exponents, digits, exponents, out];
        let mut done = 0_usize;
        for times in D::TIMES {
            let (often, tokens) = times.of(tokens.saturating_sub(done));
            if often == 0 {
                continue;
            }
            let numbers = [matrix.cols, matrix.rows, done, done];
            let count = often.saturating_mul(matrix.rows);
            self.run(times.step(), &buffers, &numbers, count)?;
            done = done.saturating_add(tokens);
        }
        Ok(())
    }

    /// Takes the tokens in `x` through a layer.
    fn pass(&self, layer: &Layer<D::Buffer>, batch: Batch) -> Result<(), Failed> {
        let (room, shape, tokens) = (&self.room, &self.shape, batch.tokens);
        let Room { x, out, up, .. } = room;
        self.normed(None, x, &layer.before, tokens)?;
        self.multiply(&layer.queries, tokens, &room.queries.raw)?;
        self.multiply(&layer.keys, tokens, &room.keys.raw)?;
        self.multiply(&layer.values, tokens, &room.values.raw)?;
        self.remember(layer, tokens)?;
        self.attend(layer, batch)?;
        let heads = shape.heads.saturating_mul(HEAD);
        let taken = self.inputs(&room.queries.raw, tokens, heads);
        self.device.run(tokens, &taken)?;
        self.multiply(&layer.out, tokens, out)?;

        let all = tokens.saturating_mul(shape.hidden);
        let add = Work::new(Step::Add, &[x, out], &[], all);
        self.normed(Some(add), x, &layer.between, tokens)?;
        self.multiply(&layer.gate, tokens, out)?;
        self.multiply(&layer.up, tokens, up)?;
        let inner = tokens.saturating_mul(shape.inner);
        let gate = Work::new(Step::Gate, &[out, up], &[], inner);
        let [measure, split] = self.inputs(out, tokens, shape.inner);
        self.device.run(tokens, &[gate, measure, split])?;
        self.multiply(&layer.down, tokens, up)?;
        self.run(Step::Add, &[x, up], &[], all)
    }

    /// The steps that scale the rows of heads of a batch and turn them by their
    /// positions.
    fn turned<'a>(
        &'a self,
        rows: &'a Rows<D::Buffer>,
        norm: &'a D::Buffer,
        (heads, count): (usize, usize),
    ) -> [Work<'a, D::Buffer>; 4] {
        let Rows {
            raw,
            factors,
            normed,
            turned,
            exponents,
        } = rows;
        let all = count.saturating_mul(HEAD);
        let turn = [normed, &self.angles, turned, &self.room.places];
        [
            Work::new(Step::NormFactor, &[raw, factors], &[HEAD], count),
            Work::new(Step::NormApply, &[raw, factors, norm, normed], &[HEAD], all),
            Work::new(Step::Turn, &turn, &[heads, HEAD], all),
            Work::new(Step::Measure, &[turned, exponents], &[HEAD], count),
        ]
    }

    /// Keeps the keys and values of a batch.
    fn remember(&self, layer: &Layer<D::Buffer>, tokens: usize) -> Result<(), Failed> {
        let Room {
            keys,
            values,
            places,
            ..
        } = &self.room;
        let rows = tokens.saturating_mul(KEPT);
        let [own_keys, own_values] = &layer.kept;
        let size = (self.shape.context, rows);
        let turned = self.turned(keys, &layer.key_norm, (KEPT, rows));
        let keep = own_keys.keep([&keys.turned, &keys.exponents, places], size);
        let steps: Vec<_> = turned.into_iter().chain(keep).collect();
        self.device.run(rows, &steps)?;
        let Rows { raw, exponents, .. } = values;
        let measure = Work::new(Step::Measure, &[raw, exponents], &[HEAD], rows);
        let [numbers, powers] = own_values.keep([raw, exponents, places], size);
        self.device.run(rows, &[measure, numbers, powers])
    }

    /// Puts in place of the queries what each takes from the values.
    fn attend(&self, layer: &Layer<D::Buffer>, batch: Batch) -> Result<(), Failed> {
        let room = &self.room;
        let heads = self.shape.heads;
        let rows = batch.tokens.saturating_mul(heads);
        let queries = &room.queries;
        let numbers = rows.saturating_mul(HEAD);
        let whole = [&queries.turned, &queries.exponents, &room.whole];
        let steps: Vec<_> = self
            .turned(queries, &layer.query_norm, (heads, rows))
            .into_iter()
            .chain([Work::new(Step::Whole, &whole, &[HEAD], numbers)])
            .collect();
        self.device.run(rows, &steps)?;

        let [keys, values] = &layer.kept;
        let Room {
            places,
            scores,
            highest,
            shares,
            sums,
            tops,
            weights,
            ..
        } = room;
        let score = [
            &room.whole,
            &queries.exponents,
            &keys.numbers,
            &keys.exponents,
            scores,
            places,
        ];
        let total = [shares, &values.exponents, sums, tops, places];
        let weigh = [shares, sums, &values.exponents, tops, weights, places];
        let gather = [weights, &values.numbers, tops, &queries.raw, places];
        let sizes = [heads, KEPT, HEAD, self.shape.context, batch.seen];
        let all = rows.saturating_mul(batch.seen);
        self.device.run(
            rows,
            &[
                Work::new(Step::Score, &score, &sizes, all),
                Work::new(Step::Highest, &[scores, highest, places], &sizes, rows),
                Work::new(Step::Share, &[scores, highest, shares, places], &sizes, all),
                Work::new(Step::Total, &total, &sizes, rows),
                Work::new(Step::Weigh, &weigh, &sizes, all),
                Work::new(Step::Gather, &gather, &sizes, numbers),
            ],
        )
    }

    /// Reads at most [`Device::BATCH`] tokens, and gives those that are picked,
    /// each with its part.
    fn read_batch(&self, batch: &[Read]) -> Result<Vec<(usize, Token)>, Failed> {
        let Room {
            x,
            out,
            places,
            wanted,
            asked,
            logits,
            chosen,
            ..
        } = &self.room;
        let tokens: Vec<Token> = batch.iter().map(|read| read.token).collect();
        let numbers = self.model.embedded(&tokens);
        self.device.write(
            x,
            &numbers.into_iter().map(f32::to_bits).collect::<Vec<_>>(),
        )?;
        let spots = batch
            .iter()
            .flat_map(|read| [number(read.text), number(read.position)]);
        self.device.write(places, &spots.collect::<Vec<_>>())?;
        let last = batch.iter().map(|read| read.position).max().unwrap_or(0);
        let size = Batch {
            tokens: batch.len(),
            seen: last.saturating_add(1),
        };
        for layer in &self.layers {
            self.pass(layer, size)?;
        }

        let picks: Vec<(u32, &Read, Sampling)> = (0..)
            .zip(batch)
            .filter_map(|(at, read)| Some((at, read, read.picks?)))
            .collect();
        if picks.is_empty() {
            return Ok(Vec::new());
        }
        let count = picks.len();
        let which: Vec<u32> = picks.iter().map(|&(at, ..)| at).collect();
        self.device.write(wanted, &which)?;
        let hidden = self.shape.hidden;
        let all = count.saturating_mul(hidden);
        self.run(Step::Pick, &[x, wanted, out], &[hidden], all)?;
        self.normed(None, out, &self.norm, count)?;
        self.multiply(&self.head, count, logits)?;
        let words = picks
            .iter()
            .flat_map(|(_, read, how)| how.words(number(read.position).saturating_add(1)));
        self.device.write(asked, &words.collect::<Vec<_>>())?;
        let sizes = [self.shape.vocabulary];
        self.run(Step::Choose, &[logits, asked, chosen], &sizes, count)?;
        let chosen = self.device.read(chosen, count)?.into_iter().map(Token::new);
        Ok(picks
            .iter()
            .map(|(_, read, _)| read.part)
            .zip(chosen)
            .collect())
    }
}

impl<D: Device> Engine for Gpu<D> {
    fn model(&self) -> Digest {
        self.model.digest()
    }

    fn places(&self) -> usize {
        self.lengths.len()
    }

    fn context(&self) -> usize {
        self.shape.context
    }

    fn batch(&self) -> usize {
        D::BATCH
    }

    fn knows(&self, token: Token) -> bool {
        self.model.knows(token)
    }

    fn read(&mut self, parts: &[Part<'_>]) -> Result<Vec<Vec<Token>>, Failed> {
        let mut reads = Vec::new();
        for (at, part) in parts.iter().enumerate() {
            let text = part.place().number();
            let Some(length) = self.lengths.get_mut(text) else {
                continue;
            };
            let from = *length;
            *length = from.saturating_add(part.tokens().len());
            if *length > self.shape.context {
                return Err(Failed::new("a text is longer than the context".to_owned()));
            }
            reads.extend((from..).zip(part.tokens()).enumerate().map(
                |(of, (position, &token))| Read {
                    part: at,
                    token,
                    text,
                    position,
                    picks: part.picks(of).then(|| part.sampling()),
                },
            ));
        }
        let mut picked = Vec::new();
        for batch in reads.chunks(D::BATCH) {
            picked.append(&mut self.read_batch(batch)?);
        }
        let of = |part| picked.iter().filter(move |&&(own, _)| own == part);
        Ok((0..parts.len())
            .map(|part| of(part).map(|&(_, token)| token).collect())
            .collect())
    }

    fn keep(&mut self, place: Place, length: usize) {
        if let Some(own) = self.lengths.get_mut(place.number()) {
            *own = length.min(*own);
        }
    }

    fn memory(&mut self, place: Place) -> Result<Digest, Failed> {
        let text = place.number();
        let length = self.lengths.get(text).copied().unwrap_or(0);
        let head = length.div_ceil(LEAF).saturating_mul(KEPT);
        let mut before = 0_usize;
        for layer in &self.layers {
            for (kind, kept) in layer.kept.iter().enumerate() {
                let first = text.saturating_mul(KEPT);
                let sizes = [KEPT, HEAD, self.shape.context, length, first, kind, before];
                let buffers = [&kept.numbers, &kept.exponents, &self.room.leaves];
                self.run(Step::Leaves, &buffers, &sizes, head)?;
            }
            before = before.saturating_add(head.saturating_mul(2));
        }
        let words = self
            .device
            .read(&self.room.leaves, before.saturating_mul(8))?;
        let (leaves, _) = words.as_chunks::<8>();
        Ok(tree(leaves.iter().map(digest).collect()))
    }
}

/// The digest whose bytes, as they lie in memory, are `words`.
fn digest(words: &[u32; 8]) -> Digest {
    let mut digest = Digest::default();
    for (bytes, word) in digest.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&word.to_ne_bytes());
    }
    digest
}

impl<D: Device> fmt::Debug for Gpu<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gpu")
            .field("shape", &self.shape)
            .field("lengths", &self.lengths)
            .finish_non_exhaustive()
    }
}
