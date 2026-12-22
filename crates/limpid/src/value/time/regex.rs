//! A small backtracking matcher for the patterns of Ruby's `Date._parse`.
//!
//! `parse.rs` writes those patterns as Ruby's `date_parse.c` writes them, and this file knows
//! the constructs they use and no others: literals, classes, `\d \D \s \S \b \A \z`, groups,
//! alternation, greedy and possessive repetition, `(?!...)`, a one-character `(?<!...)` and
//! `(?-i:...)`. It matches as Ruby's engine does: the leftmost start wins, and from there the
//! first way through the pattern, trying more of a repetition before less and the branches of
//! an alternation in order.
//!
//! The subject is characters, never more than the 128 bytes `Date._parse` accepts, so the
//! recursion below is bounded by that length times the depth of a pattern. A budget of steps
//! ends a search that would take too long, as no match.

/// How many pattern nodes one search may visit.
const BUDGET: u32 = 500_000;
/// "As many as there are", for `*` and `+`.
const UNBOUNDED: u32 = u32::MAX;

#[derive(Debug)]
pub(super) struct Pattern {
    root: Node,
    groups: usize,
}

#[derive(Debug)]
enum Node {
    Class(Class),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: u32,
        possessive: bool,
    },
    /// A capturing group and its number, from 1.
    Group {
        node: Box<Node>,
        index: usize,
    },
    /// `\A`
    Start,
    /// `\z`
    End,
    /// `\b`
    WordBoundary,
    /// `(?!...)`
    NotAhead(Box<Node>),
    /// `(?<!x)`, for one character.
    NotBehind(Class),
}

#[derive(Debug)]
struct Class {
    negated: bool,
    /// Whether letters match in either case.
    fold: bool,
    items: Vec<Item>,
}

#[derive(Clone, Copy, Debug)]
enum Item {
    Range(char, char),
    /// `\d`: Ruby's is ASCII only.
    Digit,
    /// `\s`: Ruby's is ASCII only.
    Space,
    /// `[[:alpha:]]`, which follows Unicode.
    Alpha,
    /// `[[:alnum:]]`, which follows Unicode.
    Alnum,
}

impl Class {
    fn one(c: char, fold: bool) -> Class {
        Class { negated: false, fold, items: vec![Item::Range(c, c)] }
    }

    fn of(item: Item, negated: bool) -> Class {
        Class { negated, fold: false, items: vec![item] }
    }

    fn matches(&self, c: char) -> bool {
        let found = self.items.iter().any(|item| match *item {
            Item::Range(low, high) => {
                let within = |c: char| low <= c && c <= high;
                // Ruby folds case by Unicode's rules, under which two letters beyond ASCII
                // are ASCII letters: the long s and the Kelvin sign.
                let folded = match c {
                    '\u{17f}' => 's',
                    '\u{212a}' => 'k',
                    c => c,
                };
                within(c)
                    || (self.fold
                        && (within(folded.to_ascii_lowercase())
                            || within(folded.to_ascii_uppercase())))
            }
            Item::Digit => c.is_ascii_digit(),
            Item::Space => is_space(c),
            Item::Alpha => c.is_alphabetic(),
            Item::Alnum => is_alnum(c),
        });
        found != self.negated
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// Ruby's `[[:alnum:]]`: a letter or a decimal digit of any script. Rust counts `²` and `½`
/// as numbers too, and Ruby as neither.
pub(super) fn is_alnum(c: char) -> bool {
    c.is_alphanumeric() && (c.is_ascii() || !is_other_number(c))
}

/// What `\b` takes for part of a word, which follows Unicode in Ruby: letters, digits and the
/// punctuation that connects words. Ruby counts every combining mark as well, and this the
/// alphabetic ones only.
fn is_word(c: char) -> bool {
    let connector = matches!(
        c,
        '_' | '\u{203f}' | '\u{2040}' | '\u{2054}' | '\u{fe33}' | '\u{fe34}' | '\u{fe4d}'
            ..='\u{fe4f}' | '\u{ff3f}'
    );
    is_alnum(c) || connector
}

/// Unicode's category `No`, "other number", as of Unicode 17: superscripts, fractions,
/// circled numbers and the numerals of scripts that count without decimal digits.
const OTHER_NUMBERS: [(u32, u32); 72] = [
    (0xB2, 0xB3),
    (0xB9, 0xB9),
    (0xBC, 0xBE),
    (0x9F4, 0x9F9),
    (0xB72, 0xB77),
    (0xBF0, 0xBF2),
    (0xC78, 0xC7E),
    (0xD58, 0xD5E),
    (0xD70, 0xD78),
    (0xF2A, 0xF33),
    (0x1369, 0x137C),
    (0x17F0, 0x17F9),
    (0x19DA, 0x19DA),
    (0x2070, 0x2070),
    (0x2074, 0x2079),
    (0x2080, 0x2089),
    (0x2150, 0x215F),
    (0x2189, 0x2189),
    (0x2460, 0x249B),
    (0x24EA, 0x24FF),
    (0x2776, 0x2793),
    (0x2CFD, 0x2CFD),
    (0x3192, 0x3195),
    (0x3220, 0x3229),
    (0x3248, 0x324F),
    (0x3251, 0x325F),
    (0x3280, 0x3289),
    (0x32B1, 0x32BF),
    (0xA830, 0xA835),
    (0x10107, 0x10133),
    (0x10175, 0x10178),
    (0x1018A, 0x1018B),
    (0x102E1, 0x102FB),
    (0x10320, 0x10323),
    (0x10858, 0x1085F),
    (0x10879, 0x1087F),
    (0x108A7, 0x108AF),
    (0x108FB, 0x108FF),
    (0x10916, 0x1091B),
    (0x109BC, 0x109BD),
    (0x109C0, 0x109CF),
    (0x109D2, 0x109FF),
    (0x10A40, 0x10A48),
    (0x10A7D, 0x10A7E),
    (0x10A9D, 0x10A9F),
    (0x10AEB, 0x10AEF),
    (0x10B58, 0x10B5F),
    (0x10B78, 0x10B7F),
    (0x10BA9, 0x10BAF),
    (0x10CFA, 0x10CFF),
    (0x10E60, 0x10E7E),
    (0x10F1D, 0x10F26),
    (0x10F51, 0x10F54),
    (0x10FC5, 0x10FCB),
    (0x11052, 0x11065),
    (0x111E1, 0x111F4),
    (0x1173A, 0x1173B),
    (0x118EA, 0x118F2),
    (0x11C5A, 0x11C6C),
    (0x11FC0, 0x11FD4),
    (0x16B5B, 0x16B61),
    (0x16E80, 0x16E96),
    (0x1D2C0, 0x1D2D3),
    (0x1D2E0, 0x1D2F3),
    (0x1D360, 0x1D378),
    (0x1E8C7, 0x1E8CF),
    (0x1EC71, 0x1ECAB),
    (0x1ECAD, 0x1ECAF),
    (0x1ECB1, 0x1ECB4),
    (0x1ED01, 0x1ED2D),
    (0x1ED2F, 0x1ED3D),
    (0x1F100, 0x1F10C),
];

fn is_other_number(c: char) -> bool {
    let c = u32::from(c);
    let place = |(low, high): &(u32, u32)| {
        if c < *low {
            std::cmp::Ordering::Greater
        } else if c > *high {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Equal
        }
    };
    OTHER_NUMBERS.binary_search_by(place).is_ok()
}

/// One match: where it starts and ends, and where each group does.
#[derive(Clone, Debug)]
pub(super) struct Match {
    pub start: usize,
    pub end: usize,
    groups: Vec<Option<(usize, usize)>>,
}

impl Match {
    /// The text each group matched, in the order of their numbers. `None` for a group that
    /// took no part.
    pub fn groups(&self, subject: &[char]) -> Vec<Option<String>> {
        let text = |(start, end): (usize, usize)| Some(subject.get(start..end)?.iter().collect());
        self.groups.iter().map(|group| group.and_then(text)).collect()
    }
}

impl Pattern {
    /// Reads a pattern. `None` for one this file cannot read, which no pattern of `parse.rs`
    /// is: its tests compile them all.
    pub fn new(source: &str, ignore_case: bool) -> Option<Pattern> {
        let mut reader = Reader { chars: source.chars().collect(), at: 0, groups: 0, depth: 0 };
        let root = reader.alternation(ignore_case)?;
        if reader.at != reader.chars.len() {
            return None;
        }
        Some(Pattern { root, groups: reader.groups })
    }

    /// The leftmost match in `subject`.
    pub fn search(&self, subject: &[char]) -> Option<Match> {
        let mut state =
            State { subject, groups: vec![None; self.groups], budget: BUDGET, end: None };
        for start in 0..=subject.len() {
            state.groups.iter_mut().for_each(|group| *group = None);
            let matched = step(&self.root, start, &mut state, &mut |end, state| {
                state.end = Some(end);
                true
            });
            if let (true, Some(end)) = (matched, state.end) {
                return Some(Match { start, end, groups: state.groups });
            }
            if state.budget == 0 {
                return None;
            }
        }
        None
    }

    /// Whether the pattern matches anywhere in `subject`.
    pub fn is_match(&self, subject: &[char]) -> bool {
        self.search(subject).is_some()
    }
}

struct State<'a> {
    subject: &'a [char],
    groups: Vec<Option<(usize, usize)>>,
    budget: u32,
    end: Option<usize>,
}

/// What follows a node: called with the position the node ended at, and true when the rest of
/// the pattern matches from there.
type Rest<'r> = &'r mut dyn FnMut(usize, &mut State) -> bool;

fn step(node: &Node, at: usize, state: &mut State, rest: Rest) -> bool {
    state.budget = state.budget.saturating_sub(1);
    if state.budget == 0 {
        return false;
    }
    match node {
        Node::Class(class) => match state.subject.get(at) {
            Some(c) if class.matches(*c) => rest(at.saturating_add(1), state),
            _ => false,
        },
        Node::Seq(nodes) => sequence(nodes, at, state, rest),
        Node::Alt(branches) => branches.iter().any(|branch| step(branch, at, state, rest)),
        Node::Repeat { node, min, max, possessive: false } => {
            repeat(node, *min, *max, 0, at, state, rest)
        }
        Node::Repeat { node, min, max, possessive: true } => {
            let mut at = at;
            let mut count = 0u32;
            while count < *max {
                let mut next = None;
                let matched = step(node, at, state, &mut |end, _| {
                    next = Some(end);
                    true
                });
                match next {
                    Some(end) if matched && end != at => at = end,
                    _ => break,
                }
                count = count.saturating_add(1);
            }
            count >= *min && rest(at, state)
        }
        Node::Group { node, index } => {
            let slot = index.saturating_sub(1);
            step(node, at, state, &mut |end, state| {
                let before = state.groups.get(slot).copied().flatten();
                if let Some(group) = state.groups.get_mut(slot) {
                    *group = Some((at, end));
                }
                if rest(end, state) {
                    return true;
                }
                if let Some(group) = state.groups.get_mut(slot) {
                    *group = before;
                }
                false
            })
        }
        Node::Start => at == 0 && rest(at, state),
        Node::End => at == state.subject.len() && rest(at, state),
        Node::WordBoundary => {
            let before = at.checked_sub(1).and_then(|at| state.subject.get(at));
            let after = state.subject.get(at);
            let word = |c: Option<&char>| c.is_some_and(|c| is_word(*c));
            word(before) != word(after) && rest(at, state)
        }
        Node::NotAhead(node) => !step(node, at, state, &mut |_, _| true) && rest(at, state),
        Node::NotBehind(class) => {
            let before = at.checked_sub(1).and_then(|at| state.subject.get(at));
            !before.is_some_and(|c| class.matches(*c)) && rest(at, state)
        }
    }
}

fn sequence(nodes: &[Node], at: usize, state: &mut State, rest: Rest) -> bool {
    match nodes.split_first() {
        None => rest(at, state),
        Some((first, others)) => {
            step(first, at, state, &mut |end, state| sequence(others, end, state, rest))
        }
    }
}

/// A greedy repetition: one more round first, and the rest of the pattern when that fails.
fn repeat(
    node: &Node,
    min: u32,
    max: u32,
    count: u32,
    at: usize,
    state: &mut State,
    rest: Rest,
) -> bool {
    if count < max {
        let more = step(node, at, state, &mut |end, state| {
            // A round that matched nothing would repeat for ever.
            end != at && repeat(node, min, max, count.saturating_add(1), end, state, rest)
        });
        if more {
            return true;
        }
    }
    count >= min && rest(at, state)
}

/// How deep groups may nest in a pattern's source.
const MAX_NESTING: usize = 32;

struct Reader {
    chars: Vec<char>,
    at: usize,
    groups: usize,
    depth: usize,
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at = self.at.saturating_add(1);
        Some(c)
    }

    fn eat(&mut self, text: &str) -> bool {
        let end = self.at.saturating_add(text.chars().count());
        let found = self
            .chars
            .get(self.at..end)
            .is_some_and(|chars| chars.iter().copied().eq(text.chars()));
        if found {
            self.at = end;
        }
        found
    }

    fn alternation(&mut self, fold: bool) -> Option<Node> {
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_NESTING {
            return None;
        }
        let mut branches = vec![self.branch(fold)?];
        while self.eat("|") {
            branches.push(self.branch(fold)?);
        }
        self.depth = self.depth.saturating_sub(1);
        Some(if branches.len() == 1 { branches.pop()? } else { Node::Alt(branches) })
    }

    fn branch(&mut self, fold: bool) -> Option<Node> {
        let mut nodes = Vec::new();
        while !matches!(self.peek(), None | Some('|' | ')')) {
            let atom = self.atom(fold)?;
            nodes.push(self.quantified(atom)?);
        }
        Some(Node::Seq(nodes))
    }

    fn quantified(&mut self, node: Node) -> Option<Node> {
        let (min, max) = match self.peek() {
            Some('?') => (0, 1),
            Some('*') => (0, UNBOUNDED),
            Some('+') => (1, UNBOUNDED),
            Some('{') => {
                self.next();
                let min = self.number()?;
                let max = if self.eat(",") { self.number()? } else { min };
                if !self.eat("}") {
                    return None;
                }
                return Some(Node::Repeat { node: Box::new(node), min, max, possessive: false });
            }
            _ => return Some(node),
        };
        self.next();
        let possessive = self.eat("+");
        Some(Node::Repeat { node: Box::new(node), min, max, possessive })
    }

    fn number(&mut self) -> Option<u32> {
        let mut digits = String::new();
        while let Some(c) = self.peek().filter(char::is_ascii_digit) {
            digits.push(c);
            self.next();
        }
        digits.parse().ok()
    }

    fn atom(&mut self, fold: bool) -> Option<Node> {
        match self.next()? {
            '(' => {
                let node = if self.eat("?:") {
                    self.alternation(fold)?
                } else if self.eat("?-i:") {
                    self.alternation(false)?
                } else if self.eat("?!") {
                    Node::NotAhead(Box::new(self.alternation(fold)?))
                } else if self.eat("?<!") {
                    match self.atom(fold)? {
                        Node::Class(class) => Node::NotBehind(class),
                        _ => return None,
                    }
                } else if self.peek() == Some('?') {
                    return None;
                } else {
                    self.groups = self.groups.saturating_add(1);
                    let index = self.groups;
                    Node::Group { node: Box::new(self.alternation(fold)?), index }
                };
                self.eat(")").then_some(node)
            }
            '[' => self.class(fold).map(Node::Class),
            '\\' => Some(match self.next()? {
                'd' => Node::Class(Class::of(Item::Digit, false)),
                'D' => Node::Class(Class::of(Item::Digit, true)),
                's' => Node::Class(Class::of(Item::Space, false)),
                'S' => Node::Class(Class::of(Item::Space, true)),
                'b' => Node::WordBoundary,
                'A' => Node::Start,
                'z' => Node::End,
                c if c.is_ascii_alphanumeric() => return None,
                c => Node::Class(Class::one(c, fold)),
            }),
            '.' | '*' | '+' | '?' | '{' | '^' | '$' => None,
            c => Some(Node::Class(Class::one(c, fold))),
        }
    }

    /// A bracketed class, read from after its `[`.
    fn class(&mut self, fold: bool) -> Option<Class> {
        let negated = self.eat("^");
        let mut items = Vec::new();
        loop {
            if self.eat("[:alpha:]") {
                items.push(Item::Alpha);
                continue;
            }
            if self.eat("[:alnum:]") {
                items.push(Item::Alnum);
                continue;
            }
            let low = match self.next()? {
                ']' => break,
                '[' => return None,
                '\\' => match self.next()? {
                    'd' => {
                        items.push(Item::Digit);
                        continue;
                    }
                    's' => {
                        items.push(Item::Space);
                        continue;
                    }
                    c if c.is_ascii_alphanumeric() => return None,
                    c => c,
                },
                c => c,
            };
            // A `-` between two characters makes a range, and one before the `]` is itself.
            let ranged = self.peek() == Some('-')
                && !matches!(self.chars.get(self.at.saturating_add(1)), None | Some(']'));
            let high = if ranged {
                self.next();
                self.next()?
            } else {
                low
            };
            items.push(Item::Range(low, high));
        }
        Some(Class { negated, fold, items })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(source: &str, fold: bool, subject: &str) -> Option<(String, Vec<Option<String>>)> {
        let pattern = Pattern::new(source, fold).unwrap();
        let subject: Vec<char> = subject.chars().collect();
        let matched = pattern.search(&subject)?;
        let whole = subject[matched.start..matched.end].iter().collect();
        let groups = matched.groups(&subject);
        Some((whole, groups))
    }

    fn whole(source: &str, fold: bool, subject: &str) -> Option<String> {
        found(source, fold, subject).map(|(whole, _)| whole)
    }

    #[test]
    fn the_leftmost_match_wins_and_repetition_is_greedy() {
        assert_eq!(whole(r"\d+", false, "ab 123 45").as_deref(), Some("123"));
        assert_eq!(whole(r"a|ab", false, "xab").as_deref(), Some("a"));
        assert_eq!(whole(r"\d{2}|\d{4}", false, "2024").as_deref(), Some("20"));
        assert_eq!(whole(r"(\d{2}|\d{4})-", false, "2024-").as_deref(), Some("2024-"));
        assert_eq!(whole(r"\d{2,3}", false, "12345").as_deref(), Some("123"));
        assert_eq!(whole(r"x*", false, "abc").as_deref(), Some(""));
    }

    #[test]
    fn a_repetition_gives_back_what_the_rest_needs() {
        assert_eq!(whole(r"[a-z]*z", false, "abzcz d").as_deref(), Some("abzcz"));
        assert_eq!(whole(r"\s*+,?\s*+\d", false, "  , 5").as_deref(), Some("  , 5"));
        // Possessive: the spaces are not given back to the class that follows.
        assert_eq!(whole(r"a\s*+\sb", false, "a  b"), None);
        assert_eq!(whole(r"a\s*\sb", false, "a  b").as_deref(), Some("a  b"));
    }

    #[test]
    fn groups_report_what_they_matched() {
        let (whole, groups) = found(r"(\d+)-(\d+)?(x)?", false, "a 12-34").unwrap();
        assert_eq!(whole, "12-34");
        assert_eq!(groups, [Some("12".to_string()), Some("34".to_string()), None]);
        // A group a failed branch set is forgotten.
        let (_, groups) = found(r"(?:(a)b|a(c))", false, "ac").unwrap();
        assert_eq!(groups, [None, Some("c".to_string())]);
    }

    #[test]
    fn classes_and_assertions() {
        assert_eq!(whole(r"[^-/\d\s]*", false, "ab.c-d").as_deref(), Some("ab.c"));
        assert_eq!(whole(r"[-+]\d", false, "a+1").as_deref(), Some("+1"));
        assert_eq!(whole(r"[,.:]\d", false, "a:1").as_deref(), Some(":1"));
        assert_eq!(whole(r"[^\]]+", false, "ab]c").as_deref(), Some("ab"));
        assert_eq!(whole(r"[[:alpha:].\s]+", false, "1é. b2").as_deref(), Some("é. b"));
        assert_eq!(whole(r"[^-+',./:@[:alnum:]\[\]]+", false, "a!? b").as_deref(), Some("!? "));
        assert_eq!(whole(r"\bjan", true, "xjan JAN").as_deref(), Some("JAN"));
        assert_eq!(whole(r"(?<!\d)\d+", false, "a123").as_deref(), Some("123"));
        assert_eq!(whole(r"\A\s*(\d{1,2})\s*\z", false, " 12 ").as_deref(), Some(" 12 "));
        assert_eq!(whole(r"\A\s*(\d{1,2})\s*\z", false, " 123 "), None);
        // An era is not the start of a longer word, unless a dot ended it.
        assert_eq!(
            whole(r"(a\.?d\.?)(?!(?<!\.)[a-z])", true, "adx a.d.x").as_deref(),
            Some("a.d.")
        );
    }

    #[test]
    fn case_folds_where_the_pattern_says() {
        assert_eq!(whole(r"[ap]m", true, "10 PM").as_deref(), Some("PM"));
        assert_eq!(whole(r"[ap]m", false, "10 PM"), None);
        assert_eq!(whole(r"(?-i:[[:alpha:]]+)\sdst", true, "EST DST").as_deref(), Some("EST DST"));
        assert_eq!(whole(r"(?-i:a)b", true, "AB aB").as_deref(), Some("aB"));
    }

    #[test]
    fn what_it_cannot_read_is_refused() {
        for source in [r"a.b", r"(?=a)", r"\w", r"[a", r"(a", r"a)", r"a{2", r"*a"] {
            assert!(Pattern::new(source, false).is_none(), "{source}");
        }
    }

    #[test]
    fn a_search_that_would_never_end_stops() {
        // Nested repetition over a subject that never matches: the budget ends it.
        let pattern = Pattern::new(r"(?:a*)*b", false).unwrap();
        let subject: Vec<char> = "a".repeat(128).chars().collect();
        assert!(pattern.search(&subject).is_none());
    }
}
