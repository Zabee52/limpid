//! Error kinds, their exact wording, and the one function that decides what becomes of an error.

use std::fmt;
use std::sync::Arc;

use crate::value::{MathError, NonFinite};

/// Ruby Liquid's error classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    Syntax,
    Argument,
    Context,
    FileSystem,
    Standard,
    StackLevel,
    Memory,
    ZeroDivision,
    FloatDomain,
    UndefinedVariable,
    UndefinedDropMethod,
    UndefinedFilter,
    MethodOverride,
    Disabled,
    /// A failure that is not a Liquid error, such as a host object that broke.
    Internal,
    TemplateEncoding,
}

impl ErrorKind {
    /// The class Ruby Liquid raises for this kind.
    pub fn class_name(self) -> &'static str {
        match self {
            ErrorKind::Syntax => "Liquid::SyntaxError",
            ErrorKind::Argument => "Liquid::ArgumentError",
            ErrorKind::Context => "Liquid::ContextError",
            ErrorKind::FileSystem => "Liquid::FileSystemError",
            ErrorKind::Standard => "Liquid::StandardError",
            ErrorKind::StackLevel => "Liquid::StackLevelError",
            ErrorKind::Memory => "Liquid::MemoryError",
            ErrorKind::ZeroDivision => "Liquid::ZeroDivisionError",
            ErrorKind::FloatDomain => "Liquid::FloatDomainError",
            ErrorKind::UndefinedVariable => "Liquid::UndefinedVariable",
            ErrorKind::UndefinedDropMethod => "Liquid::UndefinedDropMethod",
            ErrorKind::UndefinedFilter => "Liquid::UndefinedFilter",
            ErrorKind::MethodOverride => "Liquid::MethodOverrideError",
            ErrorKind::Disabled => "Liquid::DisabledError",
            ErrorKind::Internal => "Liquid::InternalError",
            ErrorKind::TemplateEncoding => "Liquid::TemplateEncodingError",
        }
    }
}

/// A Liquid error: a kind and a message, and a line, a template name and a markup context that
/// are each set once, by the first place that knows them.
///
/// It is one pointer wide, so a `Result` that carries it stays small.
#[derive(Clone, Debug)]
pub struct Error(Box<Fields>);

#[derive(Clone, Debug)]
struct Fields {
    kind: ErrorKind,
    message: String,
    line: Option<u32>,
    template_name: Option<Arc<str>>,
    markup_context: Option<String>,
    /// What a host failure said, which Liquid replaces with `internal` when it prints.
    cause: Option<String>,
    /// The class Ruby would raise for the cause, when the host named one.
    cause_class: Option<String>,
    recorded: bool,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Error {
        Error(Box::new(Fields {
            kind,
            message: message.into(),
            line: None,
            template_name: None,
            markup_context: None,
            cause: None,
            cause_class: None,
            recorded: false,
        }))
    }

    pub fn syntax(message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Syntax, message)
    }

    pub fn argument(message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Argument, message)
    }

    /// A host failure that is not a Liquid error. It prints as `internal`, and `cause` keeps
    /// what the host said.
    pub fn internal(cause: impl Into<String>) -> Error {
        let mut error = Error::new(ErrorKind::Internal, "internal");
        error.0.cause = Some(cause.into());
        error
    }

    /// Like [`Error::internal`], naming the exception class a Ruby host would have raised.
    ///
    /// The engine knows the class by this name alone. One name changes what becomes of the
    /// error: Ruby Liquid stands by for Ruby's `ArgumentError` around every filter and around
    /// the operator of a condition, and makes its own argument error of it there, so the
    /// message prints where another class prints `internal`. The names that count as that
    /// class are `ArgumentError` and the classes that descend from it in a Ruby that has
    /// loaded Liquid and nothing more. A class of a host's own that descends from it is one
    /// the engine cannot know: name `ArgumentError` for it.
    pub fn internal_with_class(class: impl Into<String>, cause: impl Into<String>) -> Error {
        let mut error = Error::internal(cause);
        error.0.cause_class = Some(class.into());
        error
    }

    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    /// The message alone, without the prefix, the line or the markup context.
    pub fn message(&self) -> &str {
        &self.0.message
    }

    pub fn line(&self) -> Option<u32> {
        self.0.line
    }

    pub fn template_name(&self) -> Option<&str> {
        self.0.template_name.as_deref()
    }

    pub fn markup_context(&self) -> Option<&str> {
        self.0.markup_context.as_deref()
    }

    pub fn cause(&self) -> Option<&str> {
        self.0.cause.as_deref()
    }

    pub fn cause_class(&self) -> Option<&str> {
        self.0.cause_class.as_deref()
    }

    /// Sets the line unless an earlier place already did.
    pub fn at_line(mut self, line: Option<u32>) -> Error {
        self.0.line = self.0.line.or(line);
        self
    }

    /// Sets the line, replacing what an earlier place set. Only a tag stamping its own markup
    /// error does this, as the reference does.
    pub fn on_line(mut self, line: Option<u32>) -> Error {
        self.0.line = line;
        self
    }

    /// Sets the template name unless an earlier place already did.
    pub fn in_template(mut self, name: Option<&Arc<str>>) -> Error {
        if self.0.template_name.is_none() {
            self.0.template_name = name.cloned();
        }
        self
    }

    /// Sets the template name, replacing what an earlier place set.
    pub fn named(mut self, name: &str) -> Error {
        self.0.template_name = Some(Arc::from(name));
        self
    }

    /// Sets the markup the error is about, printed as `in "markup"`.
    pub fn in_markup(mut self, markup: impl fmt::Display) -> Error {
        self.0.markup_context = Some(format!("in \"{markup}\""));
        self
    }

    /// What Ruby Liquid makes of an error at the two places where it stands by for Ruby's own
    /// `ArgumentError` (`rescue ::ArgumentError`): around a filter it invokes, in
    /// `StrainerTemplate#invoke`, and around `<`, `>`, `<=` and `>=` in a condition. An error
    /// of that class, or of one that descends from it, becomes Liquid's argument error with
    /// the same message, so inline mode prints the message instead of `internal`. Ruby raises
    /// a new error there, so the line and the template name are set afresh by whoever catches
    /// this one. Every other error stays what it is: a Liquid error, and Ruby's `RangeError`,
    /// `TypeError`, `NoMethodError` and the rest.
    pub(crate) fn liquid_argument(self) -> Error {
        match (self.0.kind, self.0.cause_class.as_deref(), self.0.cause.as_deref()) {
            (ErrorKind::Internal, Some(class), Some(cause)) if is_argument_error(class) => {
                Error::argument(cause)
            }
            _ => self,
        }
    }

    pub(crate) fn is_recorded(&self) -> bool {
        self.0.recorded
    }

    pub(crate) fn recorded(mut self) -> Error {
        self.0.recorded = true;
        self
    }
}

/// Whether Ruby's `rescue ::ArgumentError` catches an error of the class named: the class, and
/// the ones that descend from it in a Ruby that has loaded Liquid and nothing more, which is
/// Ruby's own and the date library's. `ObjectSpace.each_object(Class).select { |c| c <
/// ArgumentError }` lists them there. What another library derives from it, as ActiveSupport's
/// I18n does, is a class the engine does not know ([`Error::internal_with_class`]).
fn is_argument_error(class: &str) -> bool {
    matches!(
        class,
        "ArgumentError"
            | "Date::Error"
            | "UncaughtThrowError"
            | "IO::Buffer::MaskError"
            | "Gem::Requirement::BadRequirementError"
    )
}

impl fmt::Display for Error {
    /// `Liquid error (NAME line N): message in "markup"`, with unset parts left out.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.kind == ErrorKind::Syntax {
            "Liquid syntax error"
        } else {
            "Liquid error"
        })?;
        if let Some(line) = self.0.line {
            f.write_str(" (")?;
            if let Some(name) = &self.0.template_name {
                write!(f, "{name} ")?;
            }
            write!(f, "line {line})")?;
        }
        write!(f, ": {}", self.0.message)?;
        if let Some(context) = &self.0.markup_context {
            write!(f, " {context}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

impl From<MathError> for Error {
    fn from(error: MathError) -> Error {
        match error {
            MathError::DividedByZero => Error::new(ErrorKind::ZeroDivision, "divided by 0"),
            MathError::TooLarge => memory_limits(),
            MathError::NotFinite(number) => Error::new(
                ErrorKind::FloatDomain,
                // The wording of Ruby's BigDecimal, which Liquid hands on.
                match number {
                    NonFinite::NaN => "Computation results in 'NaN' (Not a Number)",
                    NonFinite::Infinity => "Computation results in 'Infinity'",
                    NonFinite::NegativeInfinity => "Computation results in '-Infinity'",
                },
            ),
            MathError::FloatNotFinite(number) => Error::new(
                ErrorKind::FloatDomain,
                // The wording of Ruby's Float, which is the name alone.
                match number {
                    NonFinite::NaN => "NaN",
                    NonFinite::Infinity => "Infinity",
                    NonFinite::NegativeInfinity => "-Infinity",
                },
            ),
        }
    }
}

/// Whether a render hands its first error to the caller or writes each where it happened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderMode {
    /// The first error ends the render and is returned. Ruby Liquid's `render!`.
    Raise,
    /// Each error is written where its node stood, and the render goes on. Ruby's `render`.
    #[default]
    Inline,
}

/// What `Body` does with a node's error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Record it and hand it to the caller of the render.
    Raise,
    /// Record it and write its text where the node stood.
    Write,
    /// Record it and write nothing.
    Silent,
    /// Stop the template being rendered. The template boundary decides the rest.
    Abort,
}

/// Decides what becomes of an error from the render mode, the kind and whether the node that
/// raised it is blank.
pub fn outcome(mode: RenderMode, kind: ErrorKind, blank: bool) -> Outcome {
    match (kind, mode) {
        (ErrorKind::Memory, _) => Outcome::Abort,
        (_, RenderMode::Raise) => Outcome::Raise,
        (
            ErrorKind::UndefinedVariable
            | ErrorKind::UndefinedDropMethod
            | ErrorKind::UndefinedFilter,
            RenderMode::Inline,
        ) => Outcome::Silent,
        (_, RenderMode::Inline) if blank => Outcome::Silent,
        (_, RenderMode::Inline) => Outcome::Write,
    }
}

// The wording below is Ruby Liquid's, from its locale file and its sources.

pub fn memory_limits() -> Error {
    Error::new(ErrorKind::Memory, "Memory limits exceeded")
}

pub fn nesting_too_deep() -> Error {
    Error::new(ErrorKind::StackLevel, "Nesting too deep")
}

pub fn unknown_tag(tag: &str) -> Error {
    Error::syntax(format!("Unknown tag '{tag}'"))
}

pub fn unexpected_outer_tag(tag: &str) -> Error {
    Error::syntax(format!("Unexpected outer '{tag}' tag"))
}

pub fn unexpected_else(block: &str) -> Error {
    Error::syntax(format!("{block} tag does not expect 'else' tag"))
}

pub fn invalid_delimiter(tag: &str, block: &str, delimiter: &str) -> Error {
    Error::syntax(format!("'{tag}' is not a valid delimiter for {block} tags. use {delimiter}"))
}

pub fn tag_never_closed(block: &str) -> Error {
    Error::syntax(format!("'{block}' tag was never closed"))
}

pub fn tag_termination(token: &str) -> Error {
    Error::syntax(format!("Tag '{token}' was not properly terminated with regexp: /\\%\\}}/"))
}

pub fn variable_termination(token: &str) -> Error {
    Error::syntax(format!("Variable '{token}' was not properly terminated with regexp: /\\}}\\}}/"))
}

pub fn tag_unexpected_args(tag: &str) -> Error {
    Error::syntax(format!("Syntax Error in '{tag}' - Valid syntax: {tag}"))
}

pub fn block_tag_unexpected_args(tag: &str) -> Error {
    Error::syntax(format!("Syntax Error in '{tag}' - Valid syntax: {{% {tag} %}}{{% end{tag} %}}"))
}

pub fn invalid_integer() -> Error {
    Error::argument("invalid integer")
}

/// What `for` and `tablerow` say when no `in` follows the loop variable.
pub fn for_invalid_in() -> Error {
    Error::syntax("For loops require an 'in' clause")
}

/// Ruby's `FloatDomainError`, from a float with no integer part where an integer is needed:
/// `float` is NaN or an infinity as Ruby prints it. It is not a Liquid error, so inline mode
/// prints `internal`.
pub fn float_domain(float: &str) -> Error {
    Error::internal_with_class("FloatDomainError", float)
}

// Ruby's `RangeError` from a number that a C integer does not hold, where a method takes one:
// a subscript, the places of `round`, a field of a time. None is a Liquid error.

fn range_error(message: String) -> Error {
    Error::internal_with_class("RangeError", message)
}

/// An integer no C `long` holds.
pub fn bignum_too_big() -> Error {
    range_error("bignum too big to convert into 'long'".to_string())
}

/// A float no C `long` holds: `float` is the number as C's `%.10g` prints it.
pub fn float_out_of_range(float: &str) -> Error {
    range_error(format!("float {float} out of range of integer"))
}

/// A `long` no C `int` holds.
pub fn integer_out_of_int(long: i64) -> Error {
    let side = if long < 0 { "small" } else { "big" };
    range_error(format!("integer {long} too {side} to convert to 'int'"))
}

pub fn undefined_variable(key: &str) -> Error {
    Error::new(ErrorKind::UndefinedVariable, format!("undefined variable {key}"))
}

pub fn undefined_drop_method(method: &str) -> Error {
    Error::new(ErrorKind::UndefinedDropMethod, format!("undefined method {method}"))
}

pub fn undefined_filter(name: &str) -> Error {
    Error::new(ErrorKind::UndefinedFilter, format!("undefined filter {name}"))
}

pub fn wrong_number_of_arguments(given: usize, expected: &str) -> Error {
    Error::argument(format!("wrong number of arguments (given {given}, expected {expected})"))
}

/// What the array filters say when an item's `[]` cannot take the property they were given.
pub fn cannot_select_property(property: &str) -> Error {
    Error::argument(format!("cannot select the property '{property}'"))
}

/// Ruby's `ArgumentError` for two values that have no order: from `<` and its relatives in a
/// condition, and from a sort whose comparison has no answer. `right` is the class of the right
/// value, or its text when Ruby prints that instead.
pub fn comparison_failed(left: &str, right: &str) -> Error {
    Error::argument(format!("comparison of {left} with {right} failed"))
}

pub fn disabled_tag(tag: &str) -> Error {
    Error::new(ErrorKind::Disabled, format!("{tag} usage is not allowed in this context"))
}

pub fn incompatible_encodings(left: &str, right: &str) -> Error {
    Error::internal_with_class(
        "Encoding::CompatibilityError",
        format!("incompatible character encodings: {left} and {right}"),
    )
}

/// Ruby's `ArgumentError` from a string method that reads a character that is not text in the
/// string's encoding, such as `lstrip`.
pub fn invalid_byte_sequence(encoding: &str) -> Error {
    Error::argument(format!("invalid byte sequence in {encoding}"))
}

/// What Ruby raises from a string method that refuses a string with any byte that is not text,
/// such as `rstrip` and `strip`. It is not a Liquid error, so inline mode prints `internal`.
pub fn broken_string(encoding: &str) -> Error {
    Error::internal_with_class(
        "Encoding::CompatibilityError",
        format!("invalid byte sequence in {encoding}"),
    )
}

/// Ruby's `ArgumentError` from a regular expression matched against a string that is not text,
/// as `== blank` raises it in a condition, where nothing makes it Liquid's own: inline mode
/// prints `internal`. Raised inside a filter it becomes Liquid's, as any `ArgumentError` does
/// there, and prints as [`invalid_byte_sequence`] does.
pub fn unmatchable_string(encoding: &str) -> Error {
    Error::internal_with_class("ArgumentError", format!("invalid byte sequence in {encoding}"))
}

/// Ruby's `ArgumentError` from reading a number out of a string that holds a NUL, which
/// Liquid hands on as its own.
pub fn string_contains_null_byte() -> Error {
    Error::argument("string contains null byte")
}

pub fn invalid_template_encoding() -> Error {
    Error::new(ErrorKind::TemplateEncoding, "Invalid template encoding")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_like_the_reference() {
        let error = Error::argument("invalid integer").at_line(Some(3));
        assert_eq!(error.to_string(), "Liquid error (line 3): invalid integer");
        let named = error.in_template(Some(&Arc::from("snippets/card")));
        assert_eq!(named.to_string(), "Liquid error (snippets/card line 3): invalid integer");
        let syntax =
            Error::syntax("Expected id but found pipe").in_markup("{{ | }}").at_line(Some(1));
        assert_eq!(
            syntax.to_string(),
            "Liquid syntax error (line 1): Expected id but found pipe in \"{{ | }}\""
        );
        assert_eq!(Error::internal("boom").to_string(), "Liquid error: internal");
    }

    #[test]
    fn rubys_argument_error_becomes_liquids_and_no_other_class_does() {
        for class in [
            "ArgumentError",
            "Date::Error",
            "UncaughtThrowError",
            "IO::Buffer::MaskError",
            "Gem::Requirement::BadRequirementError",
        ] {
            let error = Error::internal_with_class(class, "bad").at_line(Some(7)).liquid_argument();
            assert_eq!((error.kind(), error.message()), (ErrorKind::Argument, "bad"), "{class}");
            // It is a new error, as in Ruby: nothing of the old one's place comes with it.
            assert_eq!((error.line(), error.cause(), error.cause_class()), (None, None, None));
        }
        for class in [
            "RangeError",
            "TypeError",
            "NoMethodError",
            "FloatDomainError",
            "Encoding::CompatibilityError",
            "StandardError",
            "RuntimeError",
            // A class of a host's own, which Ruby alone knows to descend from it.
            "Shop::BadArgument",
        ] {
            let error = Error::internal_with_class(class, "bad").liquid_argument();
            assert_eq!((error.kind(), error.cause_class()), (ErrorKind::Internal, Some(class)));
        }
        let unnamed = Error::internal("bad").liquid_argument();
        assert_eq!((unnamed.kind(), unnamed.cause()), (ErrorKind::Internal, Some("bad")));
        // A Liquid error is no `ArgumentError` of Ruby's, whatever its kind.
        let liquid = Error::new(ErrorKind::ZeroDivision, "divided by 0").liquid_argument();
        assert_eq!(liquid.kind(), ErrorKind::ZeroDivision);
        let syntax = Error::syntax("x").at_line(Some(2)).liquid_argument();
        assert_eq!((syntax.kind(), syntax.line()), (ErrorKind::Syntax, Some(2)));
    }

    #[test]
    fn the_first_place_that_knows_wins() {
        let error = Error::syntax("x").at_line(Some(2)).at_line(Some(9));
        assert_eq!(error.line(), Some(2));
    }

    #[test]
    fn outcomes() {
        use ErrorKind::*;
        assert_eq!(outcome(RenderMode::Raise, Argument, true), Outcome::Raise);
        assert_eq!(outcome(RenderMode::Inline, Argument, false), Outcome::Write);
        assert_eq!(outcome(RenderMode::Inline, Argument, true), Outcome::Silent);
        assert_eq!(outcome(RenderMode::Inline, UndefinedFilter, false), Outcome::Silent);
        assert_eq!(outcome(RenderMode::Raise, Memory, false), Outcome::Abort);
    }
}
