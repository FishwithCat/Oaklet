use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use super::{Args, search};
use crate::paths::relative_text;
use crate::syntax::{self, Grammar, Symbol};
use crate::tools::{ToolContext, ToolError};

const DEFAULT_RESULTS: usize = 8;
const MAX_RESULTS: usize = 12;
const MAX_TERMS: usize = 24;
const MAX_FILES: usize = 2_048;
const MAX_SCAN_BYTES: usize = 24 * 1024 * 1024;
const SCAN_BUDGET: Duration = Duration::from_secs(6);
const WINDOW_LINES: usize = 6;
const LINE_CHARS: usize = 140;

pub(super) async fn search(ctx: &ToolContext, args: Args) -> Result<String, ToolError> {
    let query = args.query.as_deref().unwrap_or_default().trim();
    if query.is_empty() || query.len() > 4_096 {
        return Err(ToolError::InvalidArguments(
            "Supply a behavior description of up to 4096 bytes as query.".into(),
        ));
    }
    let terms = Terms::new(query);
    if terms.words.is_empty() {
        return Err(ToolError::InvalidArguments(
            "Describe the behavior using words that may appear in the source.".into(),
        ));
    }
    let scope = ctx.workspace.resolve(args.path.as_deref().unwrap_or("."))?;
    let include = args
        .include
        .as_deref()
        .map(str::trim)
        .filter(|glob| !glob.is_empty())
        .map(search::compile_glob)
        .transpose()?;
    let limit = args.limit.unwrap_or(DEFAULT_RESULTS).clamp(1, MAX_RESULTS);
    let workspace = ctx.workspace.clone();
    let cancel = ctx.cancel.clone();
    tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + SCAN_BUDGET;
        let interrupted = || cancel.is_cancelled() || Instant::now() >= deadline;
        let mut bytes = 0;
        let mut files = 0;
        let mut corpus = Corpus::default();
        let scan = search::scan_text_files(
            &workspace,
            &cancel,
            &scope,
            |path| {
                Grammar::for_path(&path.to_string_lossy()).is_some()
                    && include
                        .as_ref()
                        .is_none_or(|glob| search::matches(glob, path))
            },
            |path, source| {
                let Some(grammar) = Grammar::for_path(&path.to_string_lossy()) else {
                    return !interrupted();
                };
                if interrupted() || files == MAX_FILES || bytes + source.len() > MAX_SCAN_BYTES {
                    return false;
                }
                files += 1;
                bytes += source.len();
                corpus.add_file(relative_text(path), grammar, source, &terms, interrupted);
                !interrupted()
            },
        );
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        corpus.incomplete |= match scan {
            Ok(stopped) => stopped,
            Err(ToolError::Timeout(_)) => true,
            Err(error) => return Err(error),
        };
        Ok(corpus.render(&terms, limit))
    })
    .await
    .map_err(|error| ToolError::Failed(format!("Candidate search task failed: {error}")))?
}

struct Terms {
    words: Vec<String>,
    bits: HashMap<String, u32>,
}

impl Terms {
    fn new(query: &str) -> Self {
        let mut words = Vec::new();
        let mut bits = HashMap::new();
        let mut lower = String::new();
        for_each_word(query, |word| {
            lowercase(word, &mut lower);
            let term = stem(&lower);
            if useful(&lower) && !bits.contains_key(term) && words.len() < MAX_TERMS {
                bits.insert(term.to_owned(), 1 << words.len());
                words.push(lower.clone());
            }
        });
        Self { words, bits }
    }

    fn mask(&self, text: &str) -> u32 {
        let mut result = 0;
        let mut lower = String::new();
        for_each_word(text, |word| {
            if word.len() <= 128 {
                lowercase(word, &mut lower);
                result |= self.bits.get(stem(&lower)).copied().unwrap_or(0);
            }
        });
        result
    }
}

fn for_each_word(text: &str, mut visit: impl FnMut(&str)) {
    for word in text
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        let mut start = 0;
        let mut previous = None::<char>;
        let mut chars = word.char_indices().peekable();
        while let Some((index, ch)) = chars.next() {
            if ch.is_uppercase()
                && previous.is_some_and(|prev| {
                    prev.is_lowercase()
                        || prev.is_numeric()
                        || (prev.is_uppercase()
                            && chars.peek().is_some_and(|(_, next)| next.is_lowercase()))
                })
            {
                visit(&word[start..index]);
                start = index;
            }
            previous = Some(ch);
        }
        visit(&word[start..]);
    }
}

fn lowercase(word: &str, lower: &mut String) {
    lower.clear();
    if word.is_ascii() {
        lower.push_str(word);
        lower.make_ascii_lowercase();
    } else {
        lower.extend(word.chars().flat_map(char::to_lowercase));
    }
}

fn stem(lower: &str) -> &str {
    if !lower.is_ascii() {
        return lower;
    }
    let stem = ["ing", "ed", "ly", "ses", "xes", "s"]
        .into_iter()
        .find_map(|suffix| {
            let stem = lower.strip_suffix(suffix)?;
            let len = stem.len() + usize::from(matches!(suffix, "ses" | "xes"));
            (len >= 4).then(|| &lower[..len])
        })
        .unwrap_or(lower);
    stem.strip_suffix('e')
        .filter(|word| word.len() >= 4)
        .unwrap_or(stem)
}

fn useful(word: &str) -> bool {
    const STOP_WORDS: &str = "a about all also an and are as at be both by can could do does each
        find for from get has have how i in into is it its me no of on or our please should show so
        some than that the their them then there these they this those to us use was we were what
        when where which who will with would you your";
    (2..=128).contains(&word.len()) && !STOP_WORDS.split_ascii_whitespace().any(|stop| stop == word)
}

#[derive(Default)]
struct Corpus {
    files: Vec<SourceFile>,
    declarations: usize,
    frequency: [usize; MAX_TERMS],
    incomplete: bool,
}

struct SourceFile {
    path: String,
    source: String,
    line_terms: Vec<u32>,
    matches: Vec<MatchedDeclaration>,
}

struct MatchedDeclaration {
    symbol: Symbol,
    start: usize,
    end: usize,
    name: u32,
    signature: u32,
    local: u32,
    context: u32,
    owner_docs: u32,
}

impl Corpus {
    fn add_file(
        &mut self,
        path: String,
        grammar: Grammar,
        source: &str,
        terms: &Terms,
        interrupted: impl Fn() -> bool,
    ) {
        let lines: Vec<_> = source.lines().collect();
        let mut line_terms = Vec::with_capacity(lines.len());
        for batch in lines.chunks(128) {
            if interrupted() {
                return;
            }
            line_terms.extend(batch.iter().map(|line| terms.mask(line)));
        }
        if line_terms.iter().all(|mask| *mask == 0) {
            return;
        }
        let Ok(outline) = syntax::outline(grammar, source, 8_192, &interrupted) else {
            self.incomplete = true;
            return;
        };
        self.incomplete |= outline.truncated;
        self.declarations += outline.symbols.len();
        let path_terms = terms.mask(&path);
        let mut matches = Vec::new();
        let mut type_docs = HashMap::new();
        let mut symbols = outline.symbols.into_iter().peekable();
        while let Some(symbol) = symbols.next() {
            let anchor = symbol.name_line as usize - 1;
            let mut start = symbol.start_line - 1;
            // Include adjacent doc comments. Stop at a blank line or earlier code.
            while start > 0 && symbol.start_line - start <= 24 && comment_line(lines[start - 1]) {
                start -= 1;
            }
            let mut end = symbol.end_line.min(lines.len());
            if let Some(child) = symbols.peek().filter(|next| {
                next.start_line <= end
                    && !matches!(symbol.kind, "function" | "method" | "constructor")
            }) {
                // A container should not get a match from a nested declaration's body.
                end = (child.start_line - 1).max(anchor + 1);
            }
            let local = line_terms[start..end]
                .iter()
                .fold(0, |mask, line| mask | line);
            if local == 0 {
                continue;
            }
            for index in set_bits(local) {
                self.frequency[index] += 1;
            }
            if matches!(
                symbol.kind,
                "struct" | "enum" | "class" | "trait" | "interface" | "record"
            ) {
                let docs = line_terms[start..symbol.start_line - 1]
                    .iter()
                    .fold(0, |mask, line| mask | line);
                if docs != 0 {
                    type_docs.insert(qualified_name(&symbol, " / "), docs);
                }
            }
            matches.push(MatchedDeclaration {
                name: terms.mask(&symbol.name),
                signature: line_terms[anchor],
                context: path_terms | terms.mask(&symbol.container),
                owner_docs: 0,
                symbol,
                start,
                end,
                local,
            });
        }
        for item in &mut matches {
            if matches!(item.symbol.kind, "method" | "constructor") {
                item.owner_docs = type_docs.get(&item.symbol.container).copied().unwrap_or(0);
            }
        }
        if !matches.is_empty() {
            self.files.push(SourceFile {
                path,
                source: source.to_owned(),
                line_terms,
                matches,
            });
        }
    }

    fn render(&self, terms: &Terms, limit: usize) -> String {
        let weights = self.frequency.map(|count| {
            (1.0 + (self.declarations as f64 - count as f64 + 0.5) / (count as f64 + 0.5)).ln()
        });
        let weight = |mask| set_bits(mask).map(|index| weights[index]).sum::<f64>();
        let mut ranked = Vec::new();
        for file in &self.files {
            for item in &file.matches {
                let anchor = item.symbol.name_line as usize - 1;
                let mut best = (0.0, item.start, 0);
                for start in item.start..=item.end.saturating_sub(WINDOW_LINES).max(item.start) {
                    let end = (start + WINDOW_LINES).min(item.end);
                    let mask = file.line_terms[start..end]
                        .iter()
                        .fold(0, |mask, line| mask | line);
                    let score = weight(mask);
                    if score > best.0
                        || (score == best.0
                            && (start..end).contains(&anchor)
                            && best.1.abs_diff(anchor) > start.abs_diff(anchor))
                    {
                        best = (score, start, mask);
                    }
                }
                // Reward terms that occur together in the source, then use declaration
                // metadata and the enclosing type's docs as supporting signals.
                let score = best.0 * 2.0
                    + weight(item.local)
                    + weight(item.signature) * 0.8
                    + weight(item.name) * 0.8
                    + weight(item.context & !item.local) * 0.35
                    + weight(item.owner_docs & !item.local) * 1.6;
                ranked.push((score, file, item, best.1, best.2));
            }
        }
        ranked.sort_unstable_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| a.1.path.cmp(&b.1.path))
                .then_with(|| a.2.symbol.name_line.cmp(&b.2.symbol.name_line))
                .then_with(|| a.2.symbol.name_column.cmp(&b.2.symbol.name_column))
        });
        let mut output = if ranked.is_empty() {
            "No code candidates matched. Try words used in source identifiers or comments, or use mode for a text search.\n".to_owned()
        } else {
            format!(
                "Code candidates ({}/{}). Use a position to look up definitions or bound references.\n",
                limit.min(ranked.len()),
                ranked.len()
            )
        };
        for (_, file, item, start, window) in ranked.into_iter().take(limit) {
            let symbol = &item.symbol;
            let name = qualified_name(symbol, "::");
            let matched = set_bits(window | item.signature | item.name)
                .map(|index| terms.words[index].as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                output,
                "Candidate {}:{}:{} — {} {} (matched {})",
                file.path, symbol.name_line, symbol.name_column, symbol.kind, name, matched
            );
            let anchor = symbol.name_line as usize - 1;
            let excerpt = start..(start + WINDOW_LINES).min(item.end);
            for (index, line) in file
                .source
                .lines()
                .enumerate()
                .take(excerpt.end.max(anchor + 1))
            {
                if excerpt.contains(&index) || index == anchor {
                    let mut chars = line.chars();
                    let line: String = chars.by_ref().take(LINE_CHARS).collect();
                    let _ = writeln!(
                        output,
                        "  L{} | {}{}",
                        index + 1,
                        line.trim_end(),
                        if chars.next().is_some() { "…" } else { "" }
                    );
                }
            }
        }
        if self.incomplete {
            output.push_str("Candidate scan was incomplete. Narrow the path or include filter.\n");
        }
        output
    }
}

fn qualified_name(symbol: &Symbol, separator: &str) -> String {
    if symbol.container.is_empty() {
        symbol.name.clone()
    } else {
        format!(
            "{}{separator}{}",
            symbol.container.replace(" / ", separator),
            symbol.name
        )
    }
}

fn comment_line(line: &str) -> bool {
    let line = line.trim_start();
    ["//", "/*", "*", "# "]
        .iter()
        .any(|prefix| line.starts_with(prefix))
}

fn set_bits(mut mask: u32) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let index = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        Some(index)
    })
}
