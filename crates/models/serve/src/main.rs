//! `oleaph-models`: serves the model in a directory.

use std::{
    env,
    error::Error,
    ffi::OsString,
    fs,
    io::{self, Write as _},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
};

#[cfg(any(feature = "nvidia", target_os = "macos"))]
use oleaph_canon::Gpu;
use oleaph_canon::{Cpu, Model};
use oleaph_models::{Desk, Key, Server, Talk};
use tokio::net::TcpListener;

/// How it is called.
const USAGE: &str = "oleaph-models <directory> [--name <name>] [--listen <address>:<port>] \
                     [--on cpu|apple|nvidia] [--context <tokens>] [--at-once <requests>] [--waiting <requests>] \
                     [--key-file <file>]";

/// What the model is computed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum On {
    Cpu,
    Apple,
    Nvidia,
}

impl On {
    fn of(name: &str) -> Result<Self, String> {
        match name {
            "cpu" => Ok(Self::Cpu),
            "apple" => Ok(Self::Apple),
            "nvidia" => Ok(Self::Nvidia),
            _ => Err(format!(
                "a model is computed on cpu, apple or nvidia, not {name}"
            )),
        }
    }
}

/// What it is told to do.
#[derive(Debug, PartialEq, Eq)]
struct Options {
    directory: PathBuf,
    name: Option<String>,
    listen: SocketAddr,
    on: On,
    /// The most tokens of a request and its answer, if not the model's.
    context: Option<usize>,
    /// How many requests are answered at once.
    places: usize,
    /// How many more may wait.
    waiting: usize,
    key: Option<PathBuf>,
}

impl Options {
    fn of(args: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        let mut args = args.into_iter();
        let mut directory = None;
        let mut options = Self {
            directory: PathBuf::new(),
            name: None,
            listen: SocketAddr::from(([127, 0, 0, 1], 8000)),
            on: On::Cpu,
            context: None,
            places: 8,
            waiting: 1000,
            key: None,
        };
        while let Some(arg) = args.next() {
            let option = arg.to_str().filter(|arg| arg.starts_with("--"));
            let Some(option) = option else {
                match directory.replace(PathBuf::from(arg)) {
                    None => continue,
                    Some(_) => return Err("one directory, of one model, is served".to_owned()),
                }
            };
            let value = args
                .next()
                .ok_or_else(|| format!("{option} wants a value"))?;
            let text = value
                .to_str()
                .ok_or_else(|| format!("{option} wants a text"));
            let count = || {
                let count = text.clone()?.parse().ok().filter(|&count| count > 0);
                count.ok_or_else(|| format!("{option} wants a number from 1 on"))
            };
            match option {
                "--name" => options.name = Some(text?.to_owned()),
                "--listen" => {
                    let bad = |_| format!("{option} wants an address, such as 127.0.0.1:8000");
                    options.listen = text?.parse().map_err(bad)?;
                }
                "--on" => options.on = On::of(text?)?,
                "--context" => options.context = Some(count()?),
                "--at-once" => options.places = count()?,
                "--waiting" => options.waiting = count()?,
                "--key-file" => options.key = Some(value.into()),
                _ => return Err(format!("there is no option {option}")),
            }
        }
        options.directory = directory.ok_or("the directory of a model is wanted")?;
        Ok(options)
    }

    /// A desk for `model`.
    fn desk(&self, model: Arc<Model>) -> Result<Desk, Box<dyn Error>> {
        let context = self.context.unwrap_or_else(|| model.context());
        let places = self.places;
        let most = places.saturating_add(self.waiting);
        match self.on {
            On::Cpu => Ok(Desk::open(Cpu::new(model, places, context), most)?),
            #[cfg(target_os = "macos")]
            On::Apple => Ok(Desk::open(Gpu::apple(model, places, context)?, most)?),
            #[cfg(not(target_os = "macos"))]
            On::Apple => Err("only a Mac has a GPU of Apple".into()),
            #[cfg(feature = "nvidia")]
            On::Nvidia => Ok(Desk::open(Gpu::nvidia(model, places, context)?, most)?),
            #[cfg(not(feature = "nvidia"))]
            On::Nvidia => Err("it was built without the feature nvidia".into()),
        }
    }

    /// What clients call the model.
    fn name(&self) -> String {
        let directory = || {
            let name = self.directory.file_name()?;
            Some(name.to_string_lossy().into_owned())
        };
        self.name.clone().or_else(directory).unwrap_or_default()
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let options = Options::of(env::args_os().skip(1));
    let options = options.map_err(|why| format!("{why}\nusage: {USAGE}"))?;
    let talk = Talk::open(&options.directory)?;
    let model = Arc::new(Model::open(&options.directory)?);
    let numbers = model.digest();
    let desk = options.desk(model)?;
    let server = Server::new(&options.name(), numbers, talk, desk);
    let server = match &options.key {
        Some(file) => server.with_key(Key::new(fs::read_to_string(file)?.trim())),
        None => server,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let listener = TcpListener::bind(options.listen).await?;
        let at = listener.local_addr()?;
        writeln!(io::stdout(), "serving {} at http://{at}/v1", options.name())?;
        match server.serve(listener).await {}
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &str) -> Result<Options, String> {
        Options::of(args.split_whitespace().map(OsString::from))
    }

    #[test]
    fn a_directory_is_enough() {
        let options = options("/models/qwen3-8b/").unwrap();
        assert_eq!(options.name(), "qwen3-8b");
        assert_eq!(options.listen.to_string(), "127.0.0.1:8000");
        assert_eq!((options.on, options.context), (On::Cpu, None));
        assert_eq!(
            (options.places, options.waiting, options.key),
            (8, 1000, None)
        );
    }

    #[test]
    fn each_option_has_its_value() {
        let args = "--name q m --listen 0.0.0.0:1 --on nvidia --context 9 --at-once 2 --waiting 3 --key-file k";
        let all = options(args).unwrap();
        let expected = Options {
            directory: "m".into(),
            name: Some("q".to_owned()),
            listen: "0.0.0.0:1".parse().unwrap(),
            on: On::Nvidia,
            context: Some(9),
            places: 2,
            waiting: 3,
            key: Some("k".into()),
        };
        assert_eq!(all, expected);
        assert_eq!(all.name(), "q");
    }

    #[test]
    fn a_model_is_computed_on_what_is_named() {
        for (name, on) in [
            ("cpu", On::Cpu),
            ("apple", On::Apple),
            ("nvidia", On::Nvidia),
        ] {
            assert_eq!(On::of(name), Ok(on));
        }
    }

    #[test]
    fn what_is_not_known_is_told() {
        for (args, why) in [
            ("", "the directory of a model is wanted"),
            ("a b", "one directory, of one model, is served"),
            ("a --name", "--name wants a value"),
            (
                "a --on tpu",
                "a model is computed on cpu, apple or nvidia, not tpu",
            ),
            ("a --at-once 0", "--at-once wants a number from 1 on"),
            (
                "a --listen here",
                "--listen wants an address, such as 127.0.0.1:8000",
            ),
            ("a --fast yes", "there is no option --fast"),
        ] {
            assert_eq!(options(args), Err(why.to_owned()), "{args}");
        }
    }
}
