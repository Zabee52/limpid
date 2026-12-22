use std::sync::Arc;

use crate::legacy::parser::{Args, Cond, Expr, For, Node, NodeKind, Op, Piped, Seg};
use crate::legacy::{Error, Map, Template, Value, escape_html};

/// What one render may use. The same input always stops at the same place, unlike a timeout.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub steps: u64,
    pub output: usize,
    /// Bytes in one string, and also elements in one array.
    pub value: usize,
    pub depth: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { steps: 1_000_000, output: 4 << 20, value: 1 << 20, depth: 12 }
    }
}

/// What the application supplies to templates.
pub trait Host {
    fn snippet(&self, _name: &str) -> Option<Arc<Template>> {
        None
    }
    /// Handles `{% content_for %}`. `scope.node` says who asked.
    fn content_for(&self, _: &mut Cx, _: &Scope, name: &str, _: Passed) -> Result<(), Error> {
        Err(Error::render(format!("nothing to show for `{name}`")))
    }
    fn money(&self, amount: i64) -> String {
        amount.to_string()
    }
}

pub struct NoHost;
impl Host for NoHost {}

pub type Passed = Vec<(Arc<str>, Value)>;

struct Loop {
    var: Arc<str>,
    item: Value,
    index: usize,
    len: usize,
}

/// The variables one template can see besides the globals.
#[derive(Default)]
pub struct Scope {
    vars: Passed,
    loops: Vec<Loop>,
    /// Values handed down through `content_for`, which reach every block below.
    pub passed: Passed,
    /// The host's own handle for the thing being rendered. Templates cannot read or change it.
    pub node: Option<usize>,
}

impl Scope {
    pub fn new(node: Option<usize>, passed: Passed) -> Scope {
        Scope { vars: Vec::new(), loops: Vec::new(), passed, node }
    }

    pub fn set(&mut self, name: Arc<str>, value: Value) {
        match self.vars.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = value,
            None => self.vars.push((name, value)),
        }
    }
}

pub struct Cx<'h> {
    host: &'h dyn Host,
    globals: &'h Map,
    pub out: String,
    limits: Limits,
    steps: u64,
    depth: u32,
}

#[derive(PartialEq)]
enum Flow {
    Next,
    Break,
    Continue,
}

impl<'h> Cx<'h> {
    pub fn new(host: &'h dyn Host, globals: &'h Map, limits: Limits) -> Cx<'h> {
        Cx { host, globals, out: String::new(), limits, steps: limits.steps, depth: 0 }
    }

    pub fn render(&mut self, t: &Template, scope: &mut Scope) -> Result<(), Error> {
        if self.depth >= self.limits.depth {
            return Err(Error::limit("depth"));
        }
        self.depth += 1;
        let result = self.nodes(&t.nodes, scope, &t.name);
        self.depth -= 1;
        result.map(|_| ())
    }

    /// Runs `f` with at most `steps` of what is left. If it fails, its output is taken back.
    pub fn isolated(
        &mut self,
        steps: u64,
        f: impl FnOnce(&mut Self) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (len, before) = (self.out.len(), self.steps);
        let given = steps.min(before);
        self.steps = given;
        let result = f(self);
        self.steps += before - given;
        if result.is_err() {
            self.out.truncate(len);
        }
        result
    }

    pub fn steps_left(&self) -> u64 {
        self.steps
    }
    pub(crate) fn host(&self) -> &'h dyn Host {
        self.host
    }
    pub(crate) fn value_cap(&self) -> usize {
        self.limits.value
    }

    pub(crate) fn charge(&mut self, n: usize) -> Result<(), Error> {
        match self.steps.checked_sub(n as u64) {
            Some(left) => {
                self.steps = left;
                Ok(())
            }
            None => {
                self.steps = 0;
                Err(Error::limit("step"))
            }
        }
    }

    fn check_output(&self) -> Result<(), Error> {
        if self.out.len() > self.limits.output { Err(Error::limit("output")) } else { Ok(()) }
    }

    fn nodes(&mut self, nodes: &[Node], scope: &mut Scope, name: &Arc<str>) -> Result<Flow, Error> {
        for node in nodes {
            let flow = self.node(&node.kind, scope, name).map_err(|e| e.at(name, node.line))?;
            if flow != Flow::Next {
                return Ok(flow);
            }
        }
        Ok(Flow::Next)
    }

    fn node(&mut self, kind: &NodeKind, scope: &mut Scope, name: &Arc<str>) -> Result<Flow, Error> {
        self.charge(1)?;
        match kind {
            NodeKind::Text(t) => {
                self.out.push_str(t);
                self.check_output()?;
            }
            NodeKind::Output(p) => {
                let v = self.piped(p, scope)?;
                self.write(&v)?;
            }
            NodeKind::Assign(var, p) => {
                let v = self.piped(p, scope)?;
                scope.set(var.clone(), v);
            }
            NodeKind::Capture(var, body) => {
                let outer = std::mem::take(&mut self.out);
                let result = self.nodes(body, scope, name);
                let inner = std::mem::replace(&mut self.out, outer);
                let flow = result?;
                if inner.len() > self.limits.value {
                    return Err(Error::limit("size"));
                }
                scope.set(var.clone(), Value::Safe(inner.into()));
                return Ok(flow);
            }
            NodeKind::If(branches) => {
                for (cond, body) in branches {
                    let hit = match cond {
                        Some(c) => self.cond(c, scope)?,
                        None => true,
                    };
                    if hit {
                        return self.nodes(body, scope, name);
                    }
                }
            }
            NodeKind::Case(subject, whens, otherwise) => {
                let subject = self.eval(subject, scope)?;
                for (values, body) in whens {
                    for v in values {
                        self.charge(1)?;
                        if self.eval(v, scope)?.same(&subject) {
                            return self.nodes(body, scope, name);
                        }
                    }
                }
                return self.nodes(otherwise, scope, name);
            }
            NodeKind::For(f) => return self.for_loop(f, scope, name),
            NodeKind::Break => return Ok(Flow::Break),
            NodeKind::Continue => return Ok(Flow::Continue),
            NodeKind::Render(snippet, args) => {
                let t = self
                    .host
                    .snippet(snippet)
                    .ok_or_else(|| Error::render(format!("no snippet `{snippet}`")))?;
                let args = self.args(args, scope)?;
                let mut inner = Scope::new(None, Vec::new());
                for (k, v) in args {
                    inner.set(k, v);
                }
                self.render(&t, &mut inner)?;
            }
            NodeKind::ContentFor(what, args) => {
                let mut passed = scope.passed.clone();
                for (k, v) in self.args(args, scope)? {
                    passed.retain(|(n, _)| *n != k);
                    passed.push((k, v));
                }
                self.host.content_for(self, scope, what, passed)?;
            }
        }
        Ok(Flow::Next)
    }

    fn args(&mut self, args: &Args, scope: &Scope) -> Result<Passed, Error> {
        args.iter().map(|(k, e)| Ok((k.clone(), self.eval(e, scope)?))).collect()
    }

    fn write(&mut self, v: &Value) -> Result<(), Error> {
        match v {
            Value::Str(s) => {
                self.charge(s.len() / 256)?;
                escape_html(s, &mut self.out);
            }
            Value::Array(items) => {
                for v in items.iter() {
                    self.charge(1)?;
                    self.write(v)?;
                }
            }
            other => other.write_text(&mut self.out, self.limits.output)?,
        }
        self.check_output()
    }

    fn for_loop(&mut self, f: &For, scope: &mut Scope, name: &Arc<str>) -> Result<Flow, Error> {
        enum Items {
            List(Arc<Vec<Value>>),
            Range(i64),
        }
        // A range is walked, never built, so `(1..9999999999)` costs only the steps it takes.
        let (items, total) = match &f.over {
            Expr::Range(r) => {
                let (from, to) = (self.int(&r.0, scope)?, self.int(&r.1, scope)?);
                let len = if to < from { 0 } else { to.abs_diff(from).saturating_add(1) };
                (Items::Range(from), usize::try_from(len).unwrap_or(usize::MAX))
            }
            e => {
                let list = match self.eval(e, scope)? {
                    Value::Array(a) => a,
                    Value::Object(o) => {
                        self.charge(o.len())?;
                        let pair = |(k, v): (&Arc<str>, &Value)| {
                            Value::array(vec![Value::Str(k.clone()), v.clone()])
                        };
                        Arc::new(o.iter().map(pair).collect())
                    }
                    Value::Nil => Arc::default(),
                    _ => return Err(Error::render("`for` needs a list")),
                };
                let len = list.len();
                (Items::List(list), len)
            }
        };
        let count = |cx: &mut Self, e: &Option<Expr>| match e {
            Some(e) => cx.int(e, scope).map(|n| Some(n.max(0) as usize)),
            None => Ok(None),
        };
        let start = count(self, &f.offset)?.unwrap_or(0).min(total);
        let len = count(self, &f.limit)?.unwrap_or(usize::MAX).min(total - start);
        if len == 0 {
            return self.nodes(&f.otherwise, scope, name);
        }
        for index in 0..len {
            let at = start + if f.reversed { len - 1 - index } else { index };
            let item = match &items {
                Items::List(l) => l[at].clone(),
                Items::Range(from) => Value::Int(from.wrapping_add(at as i64)),
            };
            self.charge(1)?;
            scope.loops.push(Loop { var: f.var.clone(), item, index, len });
            let flow = self.nodes(&f.body, scope, name);
            scope.loops.pop();
            if flow? == Flow::Break {
                break;
            }
        }
        Ok(Flow::Next)
    }

    fn cond(&mut self, c: &Cond, scope: &Scope) -> Result<bool, Error> {
        self.charge(1)?;
        Ok(match c {
            Cond::Is(e) => match e {
                Expr::Empty | Expr::Blank => true,
                e => self.eval(e, scope)?.truthy(),
            },
            Cond::Not(c) => !self.cond(c, scope)?,
            Cond::And(p) => self.cond(&p.0, scope)? && self.cond(&p.1, scope)?,
            Cond::Or(p) => self.cond(&p.0, scope)? || self.cond(&p.1, scope)?,
            Cond::Cmp(a, op, b) => {
                let special = match (a, b) {
                    (Expr::Empty, x) | (x, Expr::Empty) => Some(self.eval(x, scope)?.is_empty()),
                    (Expr::Blank, x) | (x, Expr::Blank) => Some(self.eval(x, scope)?.is_blank()),
                    _ => None,
                };
                if let Some(hit) = special {
                    return match op {
                        Op::Eq => Ok(hit),
                        Op::Ne => Ok(!hit),
                        _ => Err(Error::render("`empty` and `blank` only work with == and !=")),
                    };
                }
                let (a, b) = (self.eval(a, scope)?, self.eval(b, scope)?);
                let order = || a.order(&b);
                match op {
                    Op::Eq => self.same(&a, &b)?,
                    Op::Ne => !self.same(&a, &b)?,
                    Op::Lt => order().is_some_and(|o| o.is_lt()),
                    Op::Gt => order().is_some_and(|o| o.is_gt()),
                    Op::Le => order().is_some_and(|o| o.is_le()),
                    Op::Ge => order().is_some_and(|o| o.is_ge()),
                    Op::Contains => match &a {
                        Value::Array(items) => {
                            self.charge(items.len())?;
                            items.iter().any(|v| v.same(&b))
                        }
                        Value::Object(o) => b.as_str().is_some_and(|k| o.contains_key(k)),
                        a => {
                            let (Some(a), Some(b)) = (a.as_str(), b.as_str()) else {
                                return Ok(false);
                            };
                            self.charge(a.len() / 256)?;
                            a.contains(b)
                        }
                    },
                }
            }
        })
    }

    fn same(&mut self, a: &Value, b: &Value) -> Result<bool, Error> {
        if let (Value::Array(x), Value::Array(_)) = (a, b) {
            self.charge(x.len())?;
        }
        Ok(a.same(b))
    }

    fn piped(&mut self, p: &Piped, scope: &Scope) -> Result<Value, Error> {
        let mut v = self.eval(&p.base, scope)?;
        for (filter, args) in &p.filters {
            self.charge(1)?;
            let mut given = [Value::Nil, Value::Nil];
            for (slot, e) in given.iter_mut().zip(args) {
                *slot = self.eval(e, scope)?;
            }
            v = (filter.run)(self, v, &given[..args.len()])?;
            let size = match &v {
                Value::Str(s) | Value::Safe(s) => s.len(),
                Value::Array(a) => a.len(),
                _ => 0,
            };
            if size > self.limits.value {
                return Err(Error::limit("size"));
            }
            self.charge(size / 256)?;
        }
        Ok(v)
    }

    fn int(&mut self, e: &Expr, scope: &Scope) -> Result<i64, Error> {
        match self.eval(e, scope)? {
            Value::Int(n) => Ok(n),
            Value::Float(n) => Ok(n as i64),
            v => v
                .as_str()
                .and_then(|s| s.trim().parse().ok())
                .ok_or_else(|| Error::render("expected a whole number")),
        }
    }

    fn eval(&mut self, e: &Expr, scope: &Scope) -> Result<Value, Error> {
        match e {
            Expr::Lit(v) => Ok(v.clone()),
            Expr::Empty | Expr::Blank => Ok(Value::Nil),
            Expr::Range(r) => {
                let (from, to) = (self.int(&r.0, scope)?, self.int(&r.1, scope)?);
                if to < from {
                    return Ok(Value::array(Vec::new()));
                }
                let len = to.abs_diff(from).saturating_add(1);
                self.charge(usize::try_from(len).unwrap_or(usize::MAX))?;
                Ok(Value::array((from..=to).map(Value::Int).collect()))
            }
            Expr::Var(name, path) => {
                // `forloop` is computed, so a loop does not build an object on every turn.
                if &**name == "forloop" && !scope.loops.is_empty() {
                    return Ok(forloop(&scope.loops, path));
                }
                let found = scope
                    .loops
                    .iter()
                    .rev()
                    .find(|l| l.var == *name)
                    .map(|l| &l.item)
                    .or_else(|| find(&scope.vars, name))
                    .or_else(|| find(&scope.passed, name))
                    .or_else(|| self.globals.get(name));
                match found {
                    None => Ok(Value::Nil),
                    Some(v) if path.is_empty() => Ok(v.clone()),
                    Some(v) => {
                        let v = v.clone();
                        self.walk(v, path, scope)
                    }
                }
            }
        }
    }

    fn walk(&mut self, mut cur: Value, path: &[Seg], scope: &Scope) -> Result<Value, Error> {
        for seg in path {
            let index;
            let key: &str = match seg {
                Seg::Key(k) => k,
                Seg::Index(e) => {
                    index = self.eval(e, scope)?;
                    match (&index, &cur) {
                        (Value::Int(n), Value::Array(a)) => {
                            let at = if *n < 0 { n + a.len() as i64 } else { *n };
                            let item = usize::try_from(at).ok().and_then(|i| a.get(i)).cloned();
                            cur = item.unwrap_or_default();
                            continue;
                        }
                        (i, _) => match i.as_str() {
                            Some(s) => s,
                            None => return Ok(Value::Nil),
                        },
                    }
                }
            };
            cur = match &cur {
                Value::Object(o) => match o.get(key) {
                    Some(v) => v.clone(),
                    None if key == "size" => Value::Int(o.len() as i64),
                    None => return Ok(Value::Nil),
                },
                Value::Array(a) => match key {
                    "size" => Value::Int(a.len() as i64),
                    "first" => a.first().cloned().unwrap_or_default(),
                    "last" => a.last().cloned().unwrap_or_default(),
                    _ => return Ok(Value::Nil),
                },
                Value::Str(s) | Value::Safe(s) if key == "size" => {
                    Value::Int(s.chars().count() as i64)
                }
                _ => return Ok(Value::Nil),
            };
        }
        Ok(cur)
    }
}

fn find<'a>(vars: &'a Passed, name: &Arc<str>) -> Option<&'a Value> {
    vars.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

fn forloop(loops: &[Loop], path: &[Seg]) -> Value {
    let Some((l, outer)) = loops.split_last() else { return Value::Nil };
    let Some(Seg::Key(key)) = path.first() else { return Value::Nil };
    match &**key {
        "index" => Value::Int(l.index as i64 + 1),
        "index0" => Value::Int(l.index as i64),
        "rindex" => Value::Int((l.len - l.index) as i64),
        "rindex0" => Value::Int((l.len - l.index) as i64 - 1),
        "first" => Value::Bool(l.index == 0),
        "last" => Value::Bool(l.index + 1 == l.len),
        "length" => Value::Int(l.len as i64),
        "parentloop" => forloop(outer, &path[1..]),
        _ => Value::Nil,
    }
}
