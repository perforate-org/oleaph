"""Writes a tiny random ModernBERT embedding model for oleaph-infer's tests.

The model has bekko-embedding-v1's shape at toy size (hidden 16, 2 heads,
2 layers, a 40-word vocabulary) and a late-interaction head (8 dims, 16
centroids, cap 4). Its weights are random: the tests check what the
embedder does with any model, not what this one means.

    python3 make.py OUT_DIR
    cargo run --release -p glev-infer --features tokenizer \\
        --example export_embedding_pack -- OUT_DIR OUT_DIR/tiny.pack \\
        --late OUT_DIR/late --image tiny.glevemb1

The second step runs in a glev checkout at the rev Oleaph pins. The same
model without its late-interaction head, plain.glevemb1, is the second step
without `--late`:

    cargo run --release -p glev-infer --features tokenizer \\
        --example export_embedding_pack -- OUT_DIR OUT_DIR/tiny.pack \\
        --image plain.glevemb1

and with a classifier in its place, ranker.glevemb1, the same after

    python3 make.py OUT_DIR --classifier
"""

import json
import math
import random
import struct
import sys
from pathlib import Path

WORDS = (
    "the a of to in is and port city opened year ship sea harbour nerve brain "
    "body signal organ cell treaty convention listed chemical foam fire banned "
    "when what who where which how river bridge station train"
).split()
SPECIAL = ["[PAD]", "[EOS]", "[BOS]", "[UNK]", "[MASK]"]
HIDDEN, HEADS, LAYERS, FFN = 16, 2, 2, 32
DIMS, CENTROIDS, CAP = 8, 16, 4

rng = random.Random(20261216)


def normal(count, scale):
    return [rng.gauss(0.0, scale) for _ in range(count)]


def unit_rows(rows, width):
    out = []
    for _ in range(rows):
        row = normal(width, 1.0)
        norm = math.sqrt(sum(x * x for x in row))
        out.extend(x / norm for x in row)
    return out


def write_f32(path, values):
    path.write_bytes(struct.pack(f"<{len(values)}f", *values))


def classifier():
    """The tensors that make the model a cross-encoder, at random."""
    scale = 1.0 / math.sqrt(HIDDEN)
    return {
        "head.dense.weight": ([HIDDEN, HIDDEN], normal(HIDDEN * HIDDEN, scale)),
        "head.norm.weight": ([HIDDEN], [1.0] * HIDDEN),
        "classifier.weight": ([1, HIDDEN], normal(HIDDEN, 1.0)),
        "classifier.bias": ([1], [0.25]),
    }


def main(out, more):
    out.mkdir(parents=True, exist_ok=True)
    vocab = SPECIAL + WORDS
    tensors = {
        "embeddings.tok_embeddings.weight": ([len(vocab), HIDDEN], normal(len(vocab) * HIDDEN, 1.0)),
        "embeddings.norm.weight": ([HIDDEN], [1.0] * HIDDEN),
        "final_norm.weight": ([HIDDEN], [1.0] * HIDDEN),
    }
    scale = 1.0 / math.sqrt(HIDDEN)
    for layer in range(LAYERS):
        if layer > 0:
            tensors[f"layers.{layer}.attn_norm.weight"] = ([HIDDEN], [1.0] * HIDDEN)
        tensors[f"layers.{layer}.mlp_norm.weight"] = ([HIDDEN], [1.0] * HIDDEN)
        tensors[f"layers.{layer}.attn.Wqkv.weight"] = ([3 * HIDDEN, HIDDEN], normal(3 * HIDDEN * HIDDEN, scale))
        tensors[f"layers.{layer}.attn.Wo.weight"] = ([HIDDEN, HIDDEN], normal(HIDDEN * HIDDEN, scale))
        tensors[f"layers.{layer}.mlp.Wi.weight"] = ([2 * FFN, HIDDEN], normal(2 * FFN * HIDDEN, scale))
        tensors[f"layers.{layer}.mlp.Wo.weight"] = ([HIDDEN, FFN], normal(HIDDEN * FFN, 1.0 / math.sqrt(FFN)))

    tensors.update(more)
    header, payload = {}, b""
    for name, (shape, values) in tensors.items():
        data = struct.pack(f"<{len(values)}f", *values)
        header[name] = {"dtype": "F32", "shape": shape, "data_offsets": [len(payload), len(payload) + len(data)]}
        payload += data
    head = json.dumps(header).encode()
    head += b" " * (-len(head) % 8)
    (out / "model.safetensors").write_bytes(struct.pack("<Q", len(head)) + head + payload)

    (out / "config.json").write_text(json.dumps({
        "hidden_size": HIDDEN, "num_attention_heads": HEADS, "num_hidden_layers": LAYERS,
        "intermediate_size": FFN, "global_attn_every_n_layers": 2, "global_rope_theta": 160000.0,
        "local_rope_theta": 10000.0, "local_attention": 8, "hidden_activation": "gelu",
        "norm_eps": 1e-5, "vocab_size": len(vocab), "max_position_embeddings": 64,
        "bos_token_id": 2, "eos_token_id": 1, "pad_token_id": 0,
        "attention_bias": False, "mlp_bias": False, "norm_bias": False,
    }, indent=1))

    (out / "tokenizer.json").write_text(json.dumps({
        "version": "1.0",
        "truncation": {"direction": "Right", "max_length": 64, "strategy": "LongestFirst", "stride": 0},
        "padding": None,
        "added_tokens": [
            {"id": i, "content": t, "single_word": False, "lstrip": False, "rstrip": False,
             "normalized": False, "special": True}
            for i, t in enumerate(SPECIAL)
        ],
        "normalizer": {"type": "Lowercase"},
        "pre_tokenizer": {"type": "Whitespace"},
        "post_processor": {
            "type": "TemplateProcessing",
            "single": [{"SpecialToken": {"id": "[BOS]", "type_id": 0}}, {"Sequence": {"id": "A", "type_id": 0}},
                       {"SpecialToken": {"id": "[EOS]", "type_id": 0}}],
            "pair": [{"SpecialToken": {"id": "[BOS]", "type_id": 0}}, {"Sequence": {"id": "A", "type_id": 0}},
                     {"Sequence": {"id": "B", "type_id": 1}}, {"SpecialToken": {"id": "[EOS]", "type_id": 0}}],
            "special_tokens": {
                "[BOS]": {"id": "[BOS]", "ids": [2], "tokens": ["[BOS]"]},
                "[EOS]": {"id": "[EOS]", "ids": [1], "tokens": ["[EOS]"]},
            },
        },
        "decoder": None,
        "model": {"type": "WordLevel", "vocab": {t: i for i, t in enumerate(vocab)}, "unk_token": "[UNK]"},
    }, indent=1))

    late = out / "late"
    late.mkdir(exist_ok=True)
    write_f32(late / "head.f32", normal(HIDDEN * DIMS, scale))
    write_f32(late / "centroids.f32", unit_rows(CENTROIDS, DIMS))
    (late / "quant.json").write_text(json.dumps({
        "dims": DIMS, "centroids": CENTROIDS, "bits": 2, "cap": CAP, "hidden": HIDDEN,
        "cutoffs": [-0.2, 0.0, 0.2], "weights": [-0.3, -0.1, 0.1, 0.3],
    }, indent=1))


if __name__ == "__main__":
    main(Path(sys.argv[1]), classifier() if "--classifier" in sys.argv[2:] else {})
