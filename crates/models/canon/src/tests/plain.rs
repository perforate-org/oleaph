//! Qwen3 in binary64 as its authors' code has it, word for word and slowly.

use super::made_up::{MadeUp, Table};
use crate::Token;

const HEAD: usize = 128;

fn times(matrix: &Table, x: &[f64]) -> Vec<f64> {
    let (rows, cols) = matrix.shape();
    assert_eq!(cols, x.len());
    let row = |row| (0..cols).map(|col| matrix.at(row, col) * x[col]).sum();
    (0..rows).map(row).collect()
}

fn norm(own: &Table, x: &[f64]) -> Vec<f64> {
    let count = f64::from(u32::try_from(x.len()).unwrap());
    let mean = x.iter().map(|x| x * x).sum::<f64>() / count;
    let scaled = x
        .iter()
        .enumerate()
        .map(|(i, x)| x / (mean + 1e-6).sqrt() * own.at(0, i));
    scaled.collect()
}

fn turned(position: usize, x: &[f64]) -> Vec<f64> {
    let float = |i: usize| f64::from(u32::try_from(i).unwrap());
    let half = HEAD / 2;
    (0..HEAD)
        .map(|i| {
            let angle = float(position) / 1e6_f64.powf(float(i % half) / float(half));
            if i < half {
                x[i] * angle.cos() - x[i + half] * angle.sin()
            } else {
                x[i] * angle.cos() + x[i - half] * angle.sin()
            }
        })
        .collect()
}

/// What the last token of `text` takes from all of them, each a row of `x`.
fn attended(table: impl Fn(&str) -> Table, x: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let parts = |name: &str, one: &[f64]| -> Vec<Vec<f64>> {
        times(&table(name), one)
            .chunks(HEAD)
            .map(<[f64]>::to_vec)
            .collect()
    };
    let turned = |name: &str, norm_name: &str, at: usize| -> Vec<Vec<f64>> {
        let heads = parts(name, &x[at]);
        heads
            .iter()
            .map(|head| turned(at, &norm(&table(norm_name), head)))
            .collect()
    };
    let all = 0..x.len();
    let queries: Vec<_> = all
        .clone()
        .map(|at| turned("q_proj", "q_norm", at))
        .collect();
    let keys: Vec<_> = all
        .clone()
        .map(|at| turned("k_proj", "k_norm", at))
        .collect();
    let values: Vec<_> = x.iter().map(|x| parts("v_proj", x)).collect();
    all.map(|at| {
        let taken: Vec<f64> = (0..MadeUp::HEADS)
            .flat_map(|head| {
                let own = head / 2;
                let scores: Vec<f64> = (0..=at)
                    .map(|i| {
                        let pairs = queries[at][head].iter().zip(&keys[i][own]);
                        pairs.map(|(a, b)| a * b).sum::<f64>() / 128_f64.sqrt()
                    })
                    .collect();
                let total: f64 = scores.iter().map(|score| score.exp()).sum();
                let mean = |number: usize| {
                    let weighed = scores.iter().zip(&values);
                    weighed
                        .map(|(score, value)| score.exp() / total * value[own][number])
                        .sum()
                };
                (0..HEAD).map(mean).collect::<Vec<f64>>()
            })
            .collect();
        times(&table("o_proj"), &taken)
    })
    .collect()
}

fn add(x: &[f64], y: &[f64]) -> Vec<f64> {
    x.iter().zip(y).map(|(x, y)| x + y).collect()
}

/// The logits after each token of `text`.
pub(super) fn logits(model: &MadeUp, text: &[Token]) -> Vec<f64> {
    let table = |name: &str| model.table(&format!("model.{name}.weight")).clone();
    let embedding = table("embed_tokens");
    let row = |token: &Token| {
        let row = usize::try_from(token.number()).unwrap();
        (0..MadeUp::HIDDEN)
            .map(|col| embedding.at(row, col))
            .collect()
    };
    let mut x: Vec<Vec<f64>> = text.iter().map(row).collect();
    for layer in 0..MadeUp::LAYERS {
        let own = |name: &str| table(&format!("layers.{layer}.{name}"));
        let y: Vec<_> = x.iter().map(|x| norm(&own("input_layernorm"), x)).collect();
        let taken = attended(|name| own(&format!("self_attn.{name}")), &y);
        for (one, more) in x.iter_mut().zip(taken) {
            *one = add(one, &more);
            let between = norm(&own("post_attention_layernorm"), one);
            let wide = times(&own("mlp.gate_proj"), &between);
            let gated: Vec<f64> = times(&own("mlp.up_proj"), &between)
                .iter()
                .zip(wide)
                .map(|(up, gate)| gate / (1.0 + (-gate).exp()) * up)
                .collect();
            *one = add(one, &times(&own("mlp.down_proj"), &gated));
        }
    }
    let last = table("norm");
    x.iter()
        .flat_map(|x| times(model.head(), &norm(&last, x)))
        .collect()
}
