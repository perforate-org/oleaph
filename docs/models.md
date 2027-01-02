# Serve a model of your own

`oleaph-models` serves a language model on a machine of yours, with the API of OpenAI. Apps reach it
as they [ask any model](apps.md#ask-a-model), and so does anything else that speaks that API.

What sets it apart from vLLM or llama.cpp: the same request gets the same answer, to the bit, on
every machine and whatever else is asked meanwhile. Use one of those where you need speed alone.

## Start it

Build it, fetch a model, and start it:

```sh
cargo build --release -p oleaph-models
hf download Qwen/Qwen3-0.6B --local-dir models/qwen3-0.6b
target/release/oleaph-models models/qwen3-0.6b
```

It takes the models of the Qwen3 family that are published in bfloat16, such as Qwen3-0.6B and
Qwen3-8B, as they are. Any other is refused at the start.

Ask it something:

```sh
curl http://127.0.0.1:8000/v1/chat/completions -H 'content-type: application/json' -d '{
  "model": "qwen3-0.6b",
  "messages": [{ "role": "user", "content": "Name a tree." }],
  "reasoning_effort": "none",
  "seed": 1
}'
```

For apps to ask it, name it in the file that `--models` gives each node:

```text
qwen3-0.6b http://127.0.0.1:8000/v1
```

## On a GPU

The answers are those of a processor, to the bit, on a GPU of either kind.

On a Mac with a processor of Apple, `--on apple` is all it takes.

For an NVIDIA GPU from 2020 or later, build it with the toolkit of CUDA, whose compiler
`nvcc` has to be found, and say what it runs on:

```sh
cargo build --release -p oleaph-models --features nvidia
target/release/oleaph-models models/qwen3-8b --on nvidia --context 8192 --at-once 16
```

If the libraries of CUDA are not where the linker looks, name their directory in `CUDA_LIB`.

It uses the first GPU there is: `CUDA_VISIBLE_DEVICES` chooses another.

The memory for all texts is taken at the start: `--context` times `--at-once` tokens, which take 300
KB each with Qwen3-8B, and 230 KB with Qwen3-0.6B. The model takes three bytes for each of its
numbers, which makes 25 GB with Qwen3-8B.

## Options

| Option | What it does |
| --- | --- |
| `--name <name>` | what requests call the model: otherwise the name of its directory |
| `--listen <address>:<port>` | where it is asked, `127.0.0.1:8000` if not given |
| `--on cpu`, `--on apple`, `--on nvidia` | what the model is computed on, the processor if not given |
| `--context <tokens>` | the most tokens of a request and its answer together, if not as many as the model was made for |
| `--at-once <requests>` | how many requests it answers at once, 8 if not given; each more takes memory |
| `--waiting <requests>` | how many more may wait, 1,000 if not given; the next is told `503` |
| `--key-file <file>` | the key that requests have to show, as `Authorization: Bearer <key>` |

It speaks plain HTTP. Where others could read along, put a proxy with TLS in front.

## What a request may say

It answers `POST /v1/chat/completions` and `GET /v1/models`, and `GET /health` without a key.

| Field | What it does |
| --- | --- |
| `messages` | text alone, whole or in parts |
| `temperature`, from 0 to 2 | otherwise the one that the model's makers recommend |
| `seed` | what all chance comes from: with the same seed the answer is the same |
| `max_completion_tokens`, `max_tokens` | otherwise the model goes on until it ends or its context is full |
| `stop` | one or more texts before which the answer stops |
| `stream`, `stream_options` | sends the answer as it is written |
| `tools`, `tool_choice` (`auto` or `none`) | functions that the model may ask to have called |
| `reasoning_effort` | `none` has the model answer at once; any other lets it think first |
| `chat_template_kwargs` | what else the model's template is given |

What the model thinks comes apart from its answer, in `reasoning_content`.

A request that wants something else which would change the answer, such as `top_p` or a JSON schema,
is refused with `400` and told why. It is never ignored.

## The same answer everywhere

The answer depends on the request, the files of the model and `--context` alone if the request has a
`seed` or the temperature 0. `system_fingerprint` in the answer names those files, the context and
the way the answer is computed: two servers that show the same one give the same answers.

Two answers still differ in their `id` and the moment in `created`. To have them alike to the byte,
send both servers the same header `oleaph-asked: <seconds since 1970>-<64 random digits>`, with
digits from `0` to `f`. They make the `id`, `created` and, if the request has none, the `seed` from
it. The answer then also has the header `oleaph-worked`, with a hash of what the model computed of
each token on the way: only who did the work knows it. A stream comes as a whole at its end.

What a user writes cannot end their message and begin one of the system: the tokens that do this
come from the model's template alone.
