//! liquid-spec's test filters, registered as a host registers its own.
//!
//! They are the methods of `FakeFilters` in liquid-spec's `lib/liquid/spec/test_filters.rb`,
//! and [`crate::json`] holds its `JsonFilter`. Each is written the way its Ruby source reads,
//! down to what Ruby raises for an argument the source did not expect. To support another,
//! write its function here and add its line to [`register`]. A filter that is not listed is
//! unknown to the engine, so only the specs that use it fail.
//!
//! Three of the source's filters are not what they are for Shopify:
//!
//! - `append` is not listed, because the source repeats the standard filter.
//! - `sleepy` names a variable that does not exist, so it fails before it sleeps.
//! - `handleize` is not ported. In a Ruby that has loaded ActiveSupport it makes a handle out
//!   of the text, with Unicode's NFC form and Ruby's `\p{Word}`, which this server has no
//!   tables for. It fails here with the `NameError` the source raises where ActiveSupport is
//!   not loaded, whatever the render's `active_support` is, so `scripts/versus
//!   --active-support` shows the difference. No spec that runs uses it.

use limpid::filters::arg;
use limpid::value::{concat, to_s, truthy};
use limpid::{Arity, Context, EnvironmentBuilder, Error, Str, Value};

use crate::json::json;
use crate::markers::BigDecimal;
use crate::ruby::{as_hash, each_pair, index, no_method, ruby_inspect, ruby_to_s};

/// Adds the test filters to an environment.
pub fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("ruby_default", Arity::exactly(1), ruby_default)
        .filter_fn("fake_ruby_error_filter", Arity::exactly(0), fake_ruby_error_filter)
        .filter_fn("sleepy", Arity::exactly(0), sleepy)
        .filter_fn("modify_case", Arity::exactly(1), modify_case)
        .filter_fn("fakey", Arity::between(0, 1), fakey)
        .filter_fn("raisy", Arity::exactly(0), raisy)
        .filter_fn("html_safe_in_ruby?", Arity::exactly(0), html_safe_in_ruby)
        .filter_fn("args_to_s", Arity::exactly(1), args_to_s)
        .filter_fn("asset_url", Arity::exactly(0), asset_url)
        .filter_fn("read_current_tags", Arity::exactly(0), read_current_tags)
        .filter_fn("read_template", Arity::exactly(0), read_template)
        .filter_fn("image_url", Arity::at_least(0), image_url)
        .filter_fn("product_img_url", Arity::between(0, 2), product_img_url)
        .filter_fn("handleize", Arity::exactly(0), handleize)
        .filter_fn("dup", Arity::exactly(0), dup)
        .filter_fn("translate", Arity::between(0, 1), translate)
        .filter_fn("t", Arity::between(0, 1), translate)
        .filter_fn("model_viewer_tag", Arity::between(0, 1), model_viewer_tag)
        .filter_fn("video_tag", Arity::between(0, 1), video_tag)
        .filter_fn("json", Arity::exactly(0), json)
}

/// A Ruby string put together from parts, as `"#{a}?#{b}"` and `+` do it.
struct Text {
    bytes: Vec<u8>,
    /// Stands in for the text so far where Ruby decides whether the next part may follow: it
    /// has the text's encoding and is empty, ASCII or neither, as the text is.
    shape: Str,
}

impl Text {
    fn new() -> Text {
        Text { bytes: Vec::new(), shape: Str::empty() }
    }

    /// Adds a string, or fails as Ruby does when the two encodings cannot be joined.
    fn push(&mut self, part: &Str) -> Result<(), Error> {
        self.shape = shape(&concat(&self.shape, &shape(part))?);
        self.bytes.extend_from_slice(part.as_bytes());
        Ok(())
    }

    /// Adds text the filter's source wrote.
    fn text(&mut self, part: &str) -> Result<(), Error> {
        self.push(&Str::new(part))
    }

    /// Adds `#{value}`, which is Ruby's own `to_s` of the value.
    fn interpolate(&mut self, value: &Value, cx: &mut Context) -> Result<(), Error> {
        self.push(&ruby_to_s(value, cx)?)
    }

    fn finish(self) -> Str {
        self.shape.derive(self.bytes)
    }
}

/// One byte or none, in the encoding of `text` and ASCII when `text` is.
fn shape(text: &Str) -> Str {
    match (text.is_empty(), text.is_ascii()) {
        (true, _) => text.derive(Vec::new()),
        (false, true) => text.derive(vec![b'a']),
        (false, false) => text.derive(vec![0xff]),
    }
}

/// `text || default`
fn ruby_default(input: Value, args: &[Value], _cx: &mut Context) -> Result<Value, Error> {
    Ok(if truthy(&input) { input } else { arg(args, 0).clone() })
}

fn fake_ruby_error_filter(
    _input: Value,
    _args: &[Value],
    _cx: &mut Context,
) -> Result<Value, Error> {
    Err(Error::internal_with_class("StandardError", "fake ruby error"))
}

/// `sleep(seconds.to_i / 1000.0)`, where the argument is called `ms` and nothing is called
/// `seconds`. Ruby names the anonymous class of the filters in the message.
fn sleepy(_input: Value, _args: &[Value], _cx: &mut Context) -> Result<Value, Error> {
    Err(Error::internal_with_class(
        "NameError",
        "undefined local variable or method 'seconds' for an instance of Liquid::StrainerTemplate",
    ))
}

/// `Liquid::Utils.to_s(text).upcase` when `options["case"]` is `"upcase"`, the same with
/// `downcase`, and nil for anything else.
fn modify_case(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let wanted = index(arg(args, 0), "case", cx)?;
    match wanted.as_str().map(Str::as_bytes) {
        Some(b"upcase") => cx.invoke("upcase", input, &[]),
        Some(b"downcase") => cx.invoke("downcase", input, &[]),
        _ => Ok(Value::Nil),
    }
}

/// `Liquid::Utils.to_s(text) + " (fake)"`
fn fakey(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    concat(&to_s(&input, cx)?, &Str::new(" (fake)")).map(Value::Str)
}

/// `raise "Error"`: not a Liquid error, so it prints as `internal`.
fn raisy(_input: Value, _args: &[Value], _cx: &mut Context) -> Result<Value, Error> {
    Err(Error::internal_with_class("RuntimeError", "Error"))
}

/// `text.html_safe?`. In plain Ruby only a string that arrived html-safe has the method, and
/// everything else raises `NoMethodError`. When the render's `active_support` is on every
/// object has it: true for a `SafeBuffer` and for a number, false for everything else.
fn html_safe_in_ruby(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    if !cx.active_support() {
        return match &input {
            Value::Str(text) if text.is_html_safe() => Ok(Value::Bool(true)),
            other => Err(no_method("html_safe?", other)),
        };
    }
    Ok(Value::Bool(match &input {
        Value::Str(text) => text.is_html_safe(),
        Value::Int(_) | Value::Float(_) => true,
        other => other.downcast::<BigDecimal>().is_some(),
    }))
}

/// `"primary: #{text}\n"`, then `"#{key.inspect} => #{value.inspect}, "` for each option.
fn args_to_s(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let mut out = Text::new();
    out.text("primary: ")?;
    out.push(&to_s(&input, cx)?)?;
    out.text("\n")?;
    for (key, value) in each_pair(arg(args, 0), "each", cx)? {
        out.text(&ruby_inspect(&key, cx)?)?;
        out.text(" => ")?;
        out.text(&ruby_inspect(&value, cx)?)?;
        out.text(", ")?;
    }
    Ok(Value::Str(out.finish()))
}

/// `"ruby asset_url for #{name}"`
fn asset_url(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let mut out = Text::new();
    out.text("ruby asset_url for ")?;
    out.interpolate(&input, cx)?;
    Ok(Value::Str(out.finish()))
}

/// `@context.find_variable("current_tags")`
fn read_current_tags(_input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    cx.find_variable(&Value::str("current_tags"))
}

/// `@context.find_variable("template")`
fn read_template(_input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    cx.find_variable(&Value::str("template"))
}

/// `"#{url}?#{query}"`, where the query is `"#{key}=#{value}"` for each pair of the first
/// argument, joined with `&`. Further arguments are ignored.
fn image_url(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let mut query = Text::new();
    for (at, (key, value)) in each_pair(arg(args, 0), "map", cx)?.iter().enumerate() {
        query.text(if at == 0 { "" } else { "&" })?;
        query.interpolate(key, cx)?;
        query.text("=")?;
        query.interpolate(value, cx)?;
    }
    let mut out = Text::new();
    out.interpolate(&input, cx)?;
    out.text("?")?;
    out.push(&query.finish())?;
    Ok(Value::Str(out.finish()))
}

/// `"#{input["url"]}?arg1=#{arg1}&arg2=#{arg2}"`
fn product_img_url(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let url = index(&input, "url", cx)?;
    let mut out = Text::new();
    out.interpolate(&url, cx)?;
    out.text("?arg1=")?;
    out.interpolate(arg(args, 0), cx)?;
    out.text("&arg2=")?;
    out.interpolate(arg(args, 1), cx)?;
    Ok(Value::Str(out.finish()))
}

/// `StringUtils.to_utf8_handle(Liquid::Utils.to_s(input))`, whose first line calls
/// `ActiveSupport::Multibyte::Unicode.tidy_bytes`.
fn handleize(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    to_s(&input, cx)?;
    Err(Error::internal_with_class(
        "NameError",
        "uninitialized constant StringUtils::ActiveSupport",
    ))
}

/// `input.dup`: a copy, which a template cannot tell from the value.
fn dup(input: Value, _args: &[Value], _cx: &mut Context) -> Result<Value, Error> {
    Ok(input)
}

/// `"translated-#{key}-#{slug}"`, where the slug is `"#{name}-#{value}"` for each option, joined
/// with `-`, and every part is Liquid's `to_s`. The source reads `section` and `block` first.
fn translate(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    cx.find_variable(&Value::str("section"))?;
    cx.find_variable(&Value::str("block"))?;
    let options = match args.first() {
        Some(options) => each_pair(options, "map", cx)?,
        None => Vec::new(),
    };
    let mut slug = Text::new();
    for (at, (name, value)) in options.iter().enumerate() {
        slug.text(if at == 0 { "" } else { "-" })?;
        slug.push(&to_s(name, cx)?)?;
        slug.text("-")?;
        slug.push(&to_s(value, cx)?)?;
    }
    let mut out = Text::new();
    out.text("translated-")?;
    out.push(&to_s(&input, cx)?)?;
    out.text("-")?;
    out.push(&slug.finish())?;
    Ok(Value::Str(out.finish()))
}

/// ` key="value"` for one option of a tag.
fn attribute(out: &mut Text, key: &Value, value: &Value, cx: &mut Context) -> Result<(), Error> {
    out.text(" ")?;
    out.interpolate(key, cx)?;
    out.text("=\"")?;
    out.interpolate(value, cx)?;
    out.text("\"")
}

/// A `<model-viewer>` tag. The option `image_size` goes into the poster's address and is `master`
/// when it is left out. `data-model-id` is written twice when it is set: once by name, and
/// once more with the other options. Options that are not a hash count as none.
fn model_viewer_tag(_input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let options = as_hash(arg(args, 0));
    let option = |name: &str| options.and_then(|all| all.get_str(name)).filter(|set| truthy(set));
    let mut out = Text::new();
    out.text("<model-viewer src=\"//example.com/model.glb\"")?;
    out.text(" poster=\"//example.com/preview.jpg?size=")?;
    match option("image_size") {
        Some(size) => out.interpolate(size, cx)?,
        None => out.text("master")?,
    }
    out.text("\"")?;
    if let Some(id) = option("data-model-id") {
        attribute(&mut out, &Value::str("data-model-id"), id, cx)?;
    }
    for (key, value) in options.iter().flat_map(|all| all.iter()) {
        if key.as_str().is_none_or(|key| key.as_bytes() != b"image_size") {
            attribute(&mut out, key, value, cx)?;
        }
    }
    out.text("></model-viewer>")?;
    Ok(Value::Str(out.finish()))
}

/// A `<video>` tag with one attribute for each option. Options that are not a hash count as
/// none.
fn video_tag(_input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let mut out = Text::new();
    out.text("<video src=\"//example.com/video.mp4\"")?;
    for (key, value) in as_hash(arg(args, 0)).iter().flat_map(|all| all.iter()) {
        attribute(&mut out, key, value, cx)?;
    }
    out.text("></video>")?;
    Ok(Value::Str(out.finish()))
}
