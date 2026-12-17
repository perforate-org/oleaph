//! What a body says of its procedures, so that a question asked in words
//! can be answered by calling one: a reader picks a procedure by its
//! [`Card`] and fills its arguments from the question.

/// Whether a call may write: `EVAL_RO`, `FCALL_RO`, a call of a
/// function flagged `no-writes` and a procedure whose card says it only
/// reads must not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Access {
    /// It may.
    Write,
    /// It must not: its script fails if it tries.
    Read,
}

/// What an argument holds, as its bytes spell it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// UTF-8 text.
    Text,
    /// A signed 64-bit integer in decimal.
    Integer,
    /// `true` or `false`.
    Boolean,
    /// Bytes as they are.
    Bytes,
}

/// Whether a call must give an argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Need {
    /// It must.
    Required,
    /// It may leave it out, and every argument after it.
    Optional,
}

/// One argument of a procedure.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Parameter {
    name: String,
    description: String,
    kind: Kind,
    need: Need,
}

impl Parameter {
    /// The argument `name`, which holds a `kind`, means what
    /// `description` says, and which a call gives as `need` says.
    #[must_use]
    pub const fn new(name: String, description: String, kind: Kind, need: Need) -> Self {
        Self {
            name,
            description,
            kind,
            need,
        }
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it means.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// What it holds.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Whether a call must give it.
    #[must_use]
    pub const fn need(&self) -> Need {
        self.need
    }
}

/// One procedure, as a reader picks it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Card {
    name: String,
    description: String,
    access: Access,
    prefixes: Vec<Vec<u8>>,
    parameters: Vec<Parameter>,
    results: Vec<String>,
}

impl Card {
    /// The procedure `name`, which does what `description` says, with
    /// `access`, reaching the keys under `prefixes`.
    #[must_use]
    pub const fn new(
        name: String,
        description: String,
        access: Access,
        prefixes: Vec<Vec<u8>>,
    ) -> Self {
        Self {
            name,
            description,
            access,
            prefixes,
            parameters: Vec::new(),
            results: Vec::new(),
        }
    }

    /// Taking `parameters`, in order.
    #[must_use]
    pub fn taking(mut self, parameters: Vec<Parameter>) -> Self {
        self.parameters = parameters;
        self
    }

    /// Its reply holding what `results` name.
    #[must_use]
    pub fn answering(mut self, results: Vec<String>) -> Self {
        self.results = results;
        self
    }

    /// The procedure's name, as a call names it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it does.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Whether it only reads: a question calls only those that do.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }

    /// The prefixes of the keys it reaches, which a call of it declares.
    #[must_use]
    pub fn prefixes(&self) -> &[Vec<u8>] {
        &self.prefixes
    }

    /// Its arguments, in order.
    #[must_use]
    pub fn parameters(&self) -> &[Parameter] {
        &self.parameters
    }

    /// The names of what its reply holds.
    #[must_use]
    pub fn results(&self) -> &[String] {
        &self.results
    }
}
