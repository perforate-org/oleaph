//! What a client says of itself as it connects.

use oleaph_doors::Ends;

/// The database of a client that names none.
const DATABASE: &str = "default";

/// The settings that a connection starts with.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Startup {
    /// Who the client says that it is.
    pub user: String,
    /// The database that it is to.
    pub database: String,
    /// Settings to be set, in their order.
    pub set: Vec<(String, String)>,
    /// What it asks of the protocol that there is not.
    pub unknown: Vec<String>,
    /// Where it is, and where it found the server, if that is known.
    pub ends: Option<Ends>,
}

impl Startup {
    /// What `settings` say.
    pub(crate) fn of(settings: Vec<(String, String)>) -> Self {
        let mut startup = Self {
            user: String::new(),
            database: DATABASE.to_owned(),
            set: Vec::new(),
            unknown: Vec::new(),
            ends: None,
        };
        for (name, value) in settings {
            if name.starts_with("_pq_.") {
                startup.unknown.push(name);
                continue;
            }
            match name.as_str() {
                "database" => startup.database = value,
                "options" => startup.set.extend(options(&value)),
                "user" => startup.user = value,
                _ => startup.set.push((name, value)),
            }
        }
        startup
    }
}

/// The settings among the options of a command line: `-c name=value`,
/// `-cname=value` and `--name=value`.
fn options(line: &str) -> Vec<(String, String)> {
    let mut set = Vec::new();
    let mut words = words(line).into_iter();
    while let Some(word) = words.next() {
        let setting = if word == "-c" {
            words.next()
        } else {
            let long = word.strip_prefix("--").or_else(|| word.strip_prefix("-c"));
            long.map(str::to_owned)
        };
        if let Some((name, value)) = setting.as_deref().and_then(|one| one.split_once('=')) {
            set.push((name.replace('-', "_"), value.to_owned()));
        }
    }
    set
}

/// The words of `line`, in which `\` keeps the next letter as it is.
fn words(line: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        let kept = match letter {
            '\\' => letters.next(),
            ' ' | '\t' | '\n' => {
                words.push(String::new());
                None
            }
            letter => Some(letter),
        };
        if let Some(word) = words.last_mut() {
            word.extend(kept);
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

#[cfg(test)]
mod tests {
    use super::Startup;

    fn pair(name: &str, value: &str) -> (String, String) {
        (name.to_owned(), value.to_owned())
    }

    #[test]
    fn a_client_says_its_database_and_its_settings() {
        let line = r"-c search_path=a\ b -cextra-float-digits=2 --x=y=z -d 5 -c";
        let startup = Startup::of(vec![
            pair("user", "ann"),
            pair("database", "people"),
            pair("application_name", "psql"),
            pair("options", line),
            pair("_pq_.speed", "1"),
        ]);
        let expected = Startup {
            user: "ann".to_owned(),
            database: "people".to_owned(),
            set: vec![
                pair("application_name", "psql"),
                pair("search_path", "a b"),
                pair("extra_float_digits", "2"),
                pair("x", "y=z"),
            ],
            unknown: vec!["_pq_.speed".to_owned()],
            ends: None,
        };
        assert_eq!(startup, expected);
        assert_eq!(Startup::of(Vec::new()).database, "default");
    }
}
