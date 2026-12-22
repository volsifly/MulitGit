#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Header,
    Hunk,
    Added,
    Removed,
    Context,
}

#[derive(Debug, Clone)]
pub struct UnifiedDiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct SplitDiffRow {
    pub left_num: Option<usize>,
    pub left_text: String,
    pub left_kind: DiffLineKind,
    pub right_num: Option<usize>,
    pub right_text: String,
    pub right_kind: DiffLineKind,
}

/// Parses a unified Git diff string into numbered lines for both unified and split rendering.
pub fn parse_unified(raw: &str) -> Vec<UnifiedDiffLine> {
    let mut lines = Vec::new();
    let mut old_no: usize = 0;
    let mut new_no: usize = 0;

    for raw_line in raw.lines() {
        if raw_line.starts_with("@@") {
            if let Some((o, n)) = parse_hunk_header(raw_line) {
                old_no = o;
                new_no = n;
            }
            lines.push(UnifiedDiffLine {
                kind: DiffLineKind::Hunk,
                old_line: None,
                new_line: None,
                text: raw_line.to_string(),
            });
        } else if raw_line.starts_with("diff --git")
            || raw_line.starts_with("index ")
            || raw_line.starts_with("--- ")
            || raw_line.starts_with("+++ ")
            || raw_line.starts_with("new file")
            || raw_line.starts_with("deleted file")
        {
            lines.push(UnifiedDiffLine {
                kind: DiffLineKind::Header,
                old_line: None,
                new_line: None,
                text: raw_line.to_string(),
            });
        } else if let Some(rest) = raw_line.strip_prefix('+') {
            let ln = new_no;
            new_no = new_no.saturating_add(1);
            lines.push(UnifiedDiffLine {
                kind: DiffLineKind::Added,
                old_line: None,
                new_line: Some(ln),
                text: rest.to_string(),
            });
        } else if let Some(rest) = raw_line.strip_prefix('-') {
            let ln = old_no;
            old_no = old_no.saturating_add(1);
            lines.push(UnifiedDiffLine {
                kind: DiffLineKind::Removed,
                old_line: Some(ln),
                new_line: None,
                text: rest.to_string(),
            });
        } else {
            let text = raw_line.strip_prefix(' ').unwrap_or(raw_line).to_string();
            let (o, n) = if old_no > 0 || new_no > 0 {
                let cur_o = old_no;
                let cur_n = new_no;
                old_no = old_no.saturating_add(1);
                new_no = new_no.saturating_add(1);
                (Some(cur_o), Some(cur_n))
            } else {
                (None, None)
            };
            lines.push(UnifiedDiffLine {
                kind: DiffLineKind::Context,
                old_line: o,
                new_line: n,
                text,
            });
        }
    }

    lines
}

/// Converts unified diff lines into side-by-side rows pairing adjacent removals and additions.
pub fn to_split_rows(unified: &[UnifiedDiffLine]) -> Vec<SplitDiffRow> {
    let mut rows = Vec::with_capacity(unified.len());
    let mut i = 0;

    while i < unified.len() {
        match unified[i].kind {
            DiffLineKind::Header | DiffLineKind::Hunk => {
                rows.push(SplitDiffRow {
                    left_num: None,
                    left_text: unified[i].text.clone(),
                    left_kind: unified[i].kind,
                    right_num: None,
                    right_text: String::new(),
                    right_kind: unified[i].kind,
                });
                i += 1;
            }
            DiffLineKind::Context => {
                rows.push(SplitDiffRow {
                    left_num: unified[i].old_line,
                    left_text: unified[i].text.clone(),
                    left_kind: DiffLineKind::Context,
                    right_num: unified[i].new_line,
                    right_text: unified[i].text.clone(),
                    right_kind: DiffLineKind::Context,
                });
                i += 1;
            }
            DiffLineKind::Removed | DiffLineKind::Added => {
                let mut removed = Vec::new();
                while i < unified.len() && unified[i].kind == DiffLineKind::Removed {
                    removed.push(&unified[i]);
                    i += 1;
                }
                let mut added = Vec::new();
                while i < unified.len() && unified[i].kind == DiffLineKind::Added {
                    added.push(&unified[i]);
                    i += 1;
                }
                let max_len = removed.len().max(added.len());
                for idx in 0..max_len {
                    let left = removed.get(idx);
                    let right = added.get(idx);
                    rows.push(SplitDiffRow {
                        left_num: left.and_then(|l| l.old_line),
                        left_text: left.map(|l| l.text.clone()).unwrap_or_default(),
                        left_kind: if left.is_some() {
                            DiffLineKind::Removed
                        } else {
                            DiffLineKind::Context
                        },
                        right_num: right.and_then(|r| r.new_line),
                        right_text: right.map(|r| r.text.clone()).unwrap_or_default(),
                        right_kind: if right.is_some() {
                            DiffLineKind::Added
                        } else {
                            DiffLineKind::Context
                        },
                    });
                }
            }
        }
    }

    rows
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize)> {
    // Format: @@ -12,7 +14,9 @@ optional context
    let mut parts = line.split_whitespace();
    let _at = parts.next()?;
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let old_start = old_part.split(',').next()?.parse::<usize>().ok()?;
    let new_start = new_part.split(',').next()?.parse::<usize>().ok()?;
    Some((old_start, new_start))
}
