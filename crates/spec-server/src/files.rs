//! The partials of one spec, found the way liquid-spec's file system finds them.

use std::sync::Arc;

use limpid::error::invalid_template_encoding;
use limpid::{Context, Error, ErrorKind, ParseOptions, Partial, Partials, Str};

/// The templates a spec's `filesystem` holds.
///
/// It mirrors `SimpleFileSystem` in liquid-spec's `lazy_spec.rb`: a name is looked up in lower
/// case with `.liquid` appended, and a name that is not there is a file system error.
#[derive(Clone, Debug, Default)]
pub struct Files {
    templates: Arc<Vec<(String, Str)>>,
    /// The spec's own wording for a missing template.
    missing: Option<String>,
    /// What the spec's template factory puts in front of a partial's name.
    prefix: Option<String>,
}

fn file_name(name: &str) -> String {
    let name = name.to_lowercase();
    if name.ends_with(".liquid") { name } else { format!("{name}.liquid") }
}

impl Files {
    pub fn new(
        templates: impl IntoIterator<Item = (String, Str)>,
        missing: Option<String>,
    ) -> Files {
        let templates =
            templates.into_iter().map(|(name, source)| (file_name(&name), source)).collect();
        Files { templates: Arc::new(templates), missing, prefix: None }
    }

    /// The same files, with partials named as the spec's template factory names them.
    pub fn named_with_prefix(&self, prefix: Option<&str>) -> Files {
        Files { prefix: prefix.map(str::to_string), ..self.clone() }
    }
}

impl Partials for Files {
    fn load(&self, name: &str, _options: &ParseOptions, _cx: &Context) -> Result<Partial, Error> {
        let wanted = file_name(name);
        let Some((_, source)) = self.templates.iter().find(|(file, _)| *file == wanted) else {
            let message =
                self.missing.clone().unwrap_or_else(|| format!("Could not find asset {name}"));
            return Err(Error::new(ErrorKind::FileSystem, message));
        };
        let source = source.as_str().ok_or_else(invalid_template_encoding)?;
        let name = match &self.prefix {
            Some(prefix) => format!("{prefix}{name}"),
            None => name.to_string(),
        };
        Ok(Partial::source(name, source))
    }
}
