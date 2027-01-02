//! A small made-up model, and what is asked of it.

mod made_up;
mod plain;

use std::sync::Arc;

use made_up::MadeUp;
use sha2::{Digest as _, Sha256};

use crate::{digits::Kernel, *};

fn sampling(temperature: f32) -> Sampling {
    Sampling::new(Temperature::new(temperature).unwrap(), [3; 32])
}

fn tokens(numbers: impl IntoIterator<Item = u32>) -> Vec<Token> {
    numbers.into_iter().map(Token::new).collect()
}

/// Some `length` tokens.
fn prompt(length: u32) -> Vec<Token> {
    tokens((0..length).map(|i| (i * 31 + length) % MadeUp::VOCABULARY))
}

/// A request for `most` tokens after a prompt of `length`.
fn asked(length: u32, most: usize) -> Asked {
    Asked::new(prompt(length), most, vec![], sampling(0.8))
}

/// An answer, why it ends, and what was kept of it.
type Answer = (Vec<Token>, Ended, Digest);

/// The answers to all requests, and how often a batch was read.
fn written(engine: impl Engine, all: impl IntoIterator<Item = Asked>) -> (Vec<Answer>, usize) {
    let mut writer = Writer::new(engine);
    let tickets: Vec<Ticket> = all
        .into_iter()
        .map(|asked| writer.ask(asked).unwrap())
        .collect();
    let mut answers = vec![(Vec::new(), None); tickets.len()];
    let mut steps = 0;
    while !writer.is_idle() {
        steps += 1;
        for wrote in writer.step().unwrap() {
            let at = tickets
                .iter()
                .position(|&one| one == wrote.ticket())
                .unwrap();
            assert_eq!(answers[at].1, None, "an answer went on after its end");
            answers[at].0.extend_from_slice(wrote.tokens());
            answers[at].1 = wrote.end();
        }
    }
    let ended = |(answer, end): (_, Option<_>)| {
        let (ended, memory) = end.unwrap();
        (answer, ended, memory)
    };
    (answers.into_iter().map(ended).collect(), steps)
}

fn alone(model: &Arc<Model>, asked: Asked) -> Answer {
    written(Cpu::new(Arc::clone(model), 1, 200), [asked])
        .0
        .remove(0)
}

/// On every machine, with every kernel: whoever changes a bit of what a model
/// computes makes it another function, whose answers the members that have the
/// old one do not accept.
#[test]
fn a_text_gives_the_answer_that_it_always_gave() {
    let model = MadeUp::default().open().unwrap();
    for kernel in Kernel::all() {
        let engine = Cpu::with(Arc::clone(&model), (1, 200), kernel);
        let (answers, _) = written(engine, [asked(9, 12)]);
        let (answer, ended, memory) = &answers[0];
        let answer: Vec<u32> = answer.iter().map(|token| token.number()).collect();
        assert_eq!(
            answer,
            [81, 38, 115, 173, 88, 110, 159, 253, 93, 152, 117, 65],
            "{kernel:?}"
        );
        assert_eq!(*ended, Ended::Full);
        assert_eq!(
            hex(memory),
            "496bffc7ce1277afed38ecd3f20e299826cc39b23d3b4f4685d67bece9841867",
            "{kernel:?}"
        );
    }
}

/// Compares what a GPU, which `open` gives for a model, its places and its
/// context, writes with what a processor does, also where a row is so long that
/// it is added up in stretches.
fn writes_as_a_processor<E: Engine>(open: impl Fn(Arc<Model>, usize, usize) -> E) {
    for (inner, context, places) in [(80, 200, 3), (8_200, 90, 8)] {
        let model = MadeUp::new(inner).open().unwrap();
        let all = || {
            [(70, 5), (3, 20), (64, 4), (1, 10), (65, 1), (20, 1)]
                .map(|(length, most)| asked(length, most))
                .into_iter()
                .chain([Asked::new(prompt(5), 6, vec![], sampling(0.0))])
        };
        let right: Vec<Answer> = all().map(|one| alone(&model, one)).collect();
        let (answers, _) = written(open(model, places, context), all());
        assert_eq!(answers, right, "{inner} numbers within");
    }
}

#[test]
fn a_gpu_gives_the_answers_of_a_processor() {
    writes_as_a_processor(|model, places, context| Gpu::emulated(model, places, context).unwrap());
}

#[cfg(target_os = "macos")]
#[test]
fn a_gpu_of_apple_gives_the_answers_of_a_processor() {
    writes_as_a_processor(|model, places, context| Gpu::apple(model, places, context).unwrap());
}

#[test]
fn a_text_is_no_longer_than_the_engine_is_told() {
    let model = MadeUp::default().open().unwrap();
    let whole = Gpu::emulated(Arc::clone(&model), 2, 1000).unwrap();
    assert_eq!((whole.context(), whole.places()), (model.context(), 2));
    assert_eq!(whole.batch(), 64);
    let other = Token::new(MadeUp::VOCABULARY);
    assert_eq!(
        [Token::new(0), other].map(|token| whole.knows(token)),
        [true, false]
    );
    assert_eq!(Cpu::new(Arc::clone(&model), 3, 30).places(), 3);
    let mut gpu = Gpu::emulated(Arc::clone(&model), 1, 30).unwrap();
    let all = prompt(30);
    let mut read = |tokens| {
        let part = Part::new(Place::new(0), tokens, 1, sampling(0.0));
        gpu.read(&[part]).map(|picked| picked[0].len())
    };
    assert_eq!(read(&all).unwrap(), 1);
    let why = read(&all[..1]).unwrap_err().to_string();
    assert!(why.contains("longer than the context"), "{why}");
    assert!(format!("{gpu:?}").contains("lengths: [31]"), "{gpu:?}");
    gpu.keep(Place::new(0), 0);
    let cpu = Cpu::new(Arc::clone(&model), 1, 30);
    let right = alone(&model, asked(20, 10)).0;
    for (answers, _) in [written(gpu, [asked(20, 40)]), written(cpu, [asked(20, 40)])] {
        assert_eq!(answers[0].0, right);
    }
    let many = Gpu::emulated(model, usize::MAX / 8, 30).unwrap_err();
    assert!(
        many.to_string().contains("larger than any memory"),
        "{many}"
    );
}

fn hex(digest: &Digest) -> String {
    digest
        .iter()
        .fold(String::new(), |text, byte| format!("{text}{byte:02x}"))
}

#[test]
fn an_answer_does_not_depend_on_what_else_is_written_nor_on_how_it_is_cut() {
    let model = MadeUp::default().open().unwrap();
    // Prompts that take several batches, and more requests than places.
    let all = || [(150, 5), (3, 8), (64, 4), (1, 10), (65, 1), (20, 6)].map(|(l, m)| asked(l, m));
    let right: Vec<Answer> = all().into_iter().map(|one| alone(&model, one)).collect();
    for places in [1, 3, 8] {
        let (answers, _) = written(Cpu::new(Arc::clone(&model), places, 200), all());
        assert_eq!(answers, right, "{places} places");
    }
}

#[test]
fn a_draft_changes_how_fast_an_answer_comes_and_nothing_else() {
    let model = MadeUp::default().open().unwrap();
    let right = alone(&model, asked(10, 40));
    let with = |draft: Vec<Token>| {
        let engine = Cpu::new(Arc::clone(&model), 2, 200);
        let (answers, steps) = written(engine, [asked(10, 40).with_draft(draft)]);
        assert_eq!(answers[0], right);
        steps
    };
    let other = |token: Token| Token::new((token.number() + 1) % MadeUp::VOCABULARY);
    assert_eq!(with(vec![]), 40);
    assert_eq!(with(right.0.clone()), 1);
    // Wrong at the first, in the middle, at the last.
    for (at, steps) in [(0, 40), (20, 20), (39, 1)] {
        let mut draft = right.0.clone();
        draft[at] = other(draft[at]);
        assert_eq!(with(draft), steps, "wrong at {at}");
    }
    assert_eq!(with(right.0[..30].to_vec()), 10);
    let long = [right.0.clone(), tokens(0..30)].concat();
    assert_eq!(with(long), 1);
}

#[test]
fn an_answer_ends_with_its_end_or_when_it_is_as_long_as_it_may_be() {
    let model = MadeUp::default().open().unwrap();
    let whole = alone(&model, asked(10, 40)).0;
    let end = whole[17];
    let first = whole.iter().position(|&token| token == end).unwrap();
    let stops = || Asked::new(prompt(10), 40, vec![end], sampling(0.8));
    let right = alone(&model, stops());
    assert_eq!((&right.0[..], right.1), (&whole[..=first], Ended::Stopped));
    // A draft that goes on after the end.
    assert_eq!(alone(&model, stops().with_draft(whole)), right);

    // Or with the token that is enough for who hears it.
    let mut heard = 0;
    let silent = asked(1, 1).heard_by(|_| Hears::More);
    assert!(format!("{silent:?}").contains("Listener(..)"));
    let fifth = asked(10, 40).heard_by(move |_| {
        heard += 1;
        if heard == 5 {
            Hears::Enough
        } else {
            Hears::More
        }
    });
    let (five, ended, memory) = alone(&model, fifth);
    assert_eq!((five.len(), ended), (5, Ended::Stopped));
    assert_eq!(memory, alone(&model, asked(10, 5)).2, "nothing after it");

    // The model takes 200 tokens in all.
    let (all, full, _) = alone(&model, asked(190, 40));
    assert_eq!((all.len(), full), (10, Ended::Full));
}

#[test]
fn what_cannot_be_answered_is_refused() {
    let model = MadeUp::default().open().unwrap();
    let mut writer = Writer::new(Cpu::new(model, 1, 200));
    let mut ask = |asked| writer.ask(asked).map(|_| ()).unwrap_err();
    assert_eq!(ask(asked(0, 1)), Refused::Empty);
    assert_eq!(ask(asked(1, 0)), Refused::Nothing);
    assert_eq!(
        ask(asked(200, 1)),
        Refused::Long {
            most: 200,
            has: 200
        }
    );
    let unknown = Token::new(MadeUp::VOCABULARY);
    let prompt = Asked::new(vec![unknown], 1, vec![], sampling(0.0));
    assert_eq!(ask(prompt), Refused::Unknown(unknown));
    assert_eq!(
        ask(asked(1, 5).with_draft(vec![unknown])),
        Refused::Unknown(unknown)
    );
    assert!(writer.is_idle());
}

#[test]
fn a_request_that_nobody_waits_for_leaves_its_place() {
    let model = MadeUp::default().open().unwrap();
    let right = alone(&model, asked(7, 5));
    let mut writer = Writer::new(Cpu::new(model, 1, 200));
    let first = writer.ask(asked(5, 100)).unwrap();
    let second = writer.ask(asked(6, 100)).unwrap();
    let third = writer.ask(asked(7, 5)).unwrap();
    assert_eq!(writer.step().unwrap()[0].ticket(), first);
    writer.forget(first);
    writer.forget(second);
    let mut answer = Vec::new();
    while !writer.is_idle() {
        for wrote in writer.step().unwrap() {
            assert_eq!(wrote.ticket(), third);
            answer.extend_from_slice(wrote.tokens());
        }
    }
    assert_eq!(answer, right.0);
}

/// What the model computes is Qwen3, close to what floating-point numbers give.
#[test]
fn the_logits_are_those_of_the_published_model() {
    let mut made_up = MadeUp::default();
    compares(&made_up);
    made_up.part();
    compares(&made_up);
}

/// Compares the logits of a model with those of floating-point numbers.
fn compares(made_up: &MadeUp) {
    let model = made_up.open().unwrap();
    let text = prompt(40);
    let spots: Vec<_> = (0..text.len()).map(|at| model::Spot::new(0, at)).collect();
    let mut kept: Vec<_> = model
        .layers()
        .map(|_| vec![model::Kept::default()])
        .collect();
    let x = model.read(&text, &spots, &mut kept, Kernel::Plain);
    let ours = model.logits(&[&x], Kernel::Plain);
    let theirs = plain::logits(made_up, &text);
    assert_eq!(ours.len(), theirs.len());
    let most = theirs
        .iter()
        .fold(0_f64, |most, logit| most.max(logit.abs()));
    for (our, their) in ours.iter().zip(theirs) {
        assert!(
            (f64::from(*our) - their).abs() < 2e-5 * most,
            "{our} is not {their}"
        );
    }
}

#[test]
fn a_model_is_known_by_the_hash_of_its_files() {
    let mut made_up = MadeUp::default();
    let whole = made_up.open().unwrap();
    assert_eq!(whole.digest(), made_up.hashes()[0]);
    let gpu = Gpu::emulated(Arc::clone(&whole), 1, 30).unwrap();
    let cpu = Cpu::new(Arc::clone(&whole), 1, 30);
    assert_eq!([gpu.model(), cpu.model()], [whole.digest(); 2]);

    made_up.split(3);
    let parts = made_up.open().unwrap();
    let all: Digest = Sha256::digest(made_up.hashes().concat()).into();
    assert_eq!(parts.digest(), all);
    assert_eq!(alone(&parts, asked(5, 9)), alone(&whole, asked(5, 9)));
}

#[test]
fn a_file_that_is_none_of_a_model_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let config = MadeUp::default().config();
    std::fs::write(dir.path().join("config.json"), config).unwrap();
    for (length, why) in [(1_u64 << 27, "EOF"), ((1 << 27) + 1, "its head has no end")] {
        let head = length.to_le_bytes();
        std::fs::write(dir.path().join("model.safetensors"), head).unwrap();
        let told = Model::open(dir.path()).unwrap_err().to_string();
        assert!(told.contains(why), "{told}");
    }
}

#[test]
fn another_kind_of_model_is_refused() {
    let why = |change: fn(&mut MadeUp)| {
        let mut made_up = MadeUp::default();
        change(&mut made_up);
        made_up.open().unwrap_err().to_string()
    };
    for (name, value) in [
        ("model_type", "\"llama\""),
        ("head_dim", "64"),
        ("num_key_value_heads", "4"),
        ("rms_norm_eps", "1e-5"),
        ("rope_theta", "10000"),
        ("rope_scaling", "{}"),
        ("attention_bias", "true"),
        ("hidden_act", "\"gelu\""),
    ] {
        let mut made_up = MadeUp::default();
        made_up.configure(name, value);
        let told = made_up.open().unwrap_err().to_string();
        assert!(told.contains(name), "{name}: {told}");
    }
    let missing = why(|made_up| made_up.remove("model.layers.1.mlp.up_proj.weight"));
    assert_eq!(
        missing,
        "the model has no model.layers.1.mlp.up_proj.weight"
    );
    for name in MadeUp::default().names() {
        let mut made_up = MadeUp::default();
        made_up.widen(&name);
        let told = made_up.open().unwrap_err().to_string();
        assert!(told.contains("do not fit each other"), "{name}: {told}");
    }
    assert!(why(|made_up| made_up.cut(1)).contains("model-0.safetensors"));
    assert!(why(|made_up| made_up.kind("F32")).contains("no table of bfloat16"));
}
