//! SIE 4B/4E/4I (Standard Import Export) Swedish accounting format codec.
//!
//! Produces spec-compliant PC8 (CP437) CRLF-terminated SIE 4E files directly
//! importable into Fortnox, Bokio, Visma, Accounted, and Swedish audit tools,
//! and parses SIE 4I/4E files back into structured Rust records.

use anyhow::{Result, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};

/// Encode UTF-8 string into CP437 (PC8) bytes per SIE 4B specification.
pub fn encode_cp437(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let b = match ch {
            '\u{0000}'..='\u{007F}' => ch as u8,
            'Ç' => 0x80,
            'ü' => 0x81,
            'é' => 0x82,
            'â' => 0x83,
            'ä' => 0x84,
            'à' => 0x85,
            'å' => 0x86,
            'ç' => 0x87,
            'ê' => 0x88,
            'ë' => 0x89,
            'è' => 0x8A,
            'ï' => 0x8B,
            'î' => 0x8C,
            'ì' => 0x8D,
            'Ä' => 0x8E,
            'Å' => 0x8F,
            'É' => 0x90,
            'æ' => 0x91,
            'Æ' => 0x92,
            'ô' => 0x93,
            'ö' => 0x94,
            'ò' => 0x95,
            'û' => 0x96,
            'ù' => 0x97,
            'ÿ' => 0x98,
            'Ö' => 0x99,
            'Ü' => 0x9A,
            '£' => 0x9C,
            'á' => 0xA0,
            'í' => 0xA1,
            'ó' => 0xA2,
            'ú' => 0xA3,
            'ñ' => 0xA4,
            'Ñ' => 0xA5,
            'ø' => 0x9B,
            'Ø' => 0x9D,
            '–' | '—' | '−' => b'-',
            '€' => b'E',
            _ => b'?',
        };
        out.push(b);
    }
    out
}

/// Decode CP437 (PC8) or UTF-8 SIE file bytes into a UTF-8 String.
pub fn decode_sie_bytes(raw: &[u8]) -> String {
    // If valid UTF-8 and contains no PC8 Swedish high bytes disguised as invalid UTF-8,
    // check whether `#FORMAT PC8` appears; SIE standard files are CP437.
    let is_pc8 = raw
        .windows(11)
        .any(|w| w.eq_ignore_ascii_case(b"#FORMAT PC8"));
    if !is_pc8 && let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    for &b in raw {
        let ch = match b {
            0x00..=0x7F => b as char,
            0x80 => 'Ç',
            0x81 => 'ü',
            0x82 => 'é',
            0x83 => 'â',
            0x84 => 'ä',
            0x85 => 'à',
            0x86 => 'å',
            0x87 => 'ç',
            0x88 => 'ê',
            0x89 => 'ë',
            0x8A => 'è',
            0x8B => 'ï',
            0x8C => 'î',
            0x8D => 'ì',
            0x8E => 'Ä',
            0x8F => 'Å',
            0x90 => 'É',
            0x91 => 'æ',
            0x92 => 'Æ',
            0x93 => 'ô',
            0x94 => 'ö',
            0x95 => 'ò',
            0x96 => 'û',
            0x97 => 'ù',
            0x98 => 'ÿ',
            0x99 => 'Ö',
            0x9A => 'Ü',
            0x9B => 'ø',
            0x9C => '£',
            0x9D => 'Ø',
            0xA0 => 'á',
            0xA1 => 'í',
            0xA2 => 'ó',
            0xA3 => 'ú',
            0xA4 => 'ñ',
            0xA5 => 'Ñ',
            _ => '?',
        };
        out.push(ch);
    }
    out
}

fn sie_quote(s: &str) -> String {
    let clean = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n'], " ");
    format!("\"{clean}\"")
}

fn format_sie_date(iso: &str) -> String {
    iso.replace('-', "")
}

fn parse_sie_date(d: &str) -> String {
    let trimmed = d.trim();
    if trimmed.len() == 8 && trimmed.chars().all(|c| c.is_ascii_digit()) {
        format!("{}-{}-{}", &trimmed[0..4], &trimmed[4..6], &trimmed[6..8])
    } else {
        trimmed.to_string()
    }
}

pub fn format_minor_sie(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

pub fn parse_minor_sie(s: &str) -> Result<i64> {
    let trimmed = s.trim().replace(',', ".");
    if trimmed.is_empty() {
        return Ok(0);
    }
    let neg = trimmed.starts_with('-');
    let body = trimmed.trim_start_matches(['-', '+']);
    let mut parts = body.split('.');
    let whole: i64 = parts
        .next()
        .unwrap_or("0")
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid SIE amount: {s}"))?;
    let frac_str = parts.next().unwrap_or("");
    let frac: i64 = match frac_str.len() {
        0 => 0,
        1 => frac_str.parse::<i64>().map_err(|_| anyhow::anyhow!("invalid SIE amount: {s}"))? * 10,
        _ => frac_str[0..2]
            .parse::<i64>()
            .map_err(|_| anyhow::anyhow!("invalid SIE amount: {s}"))?,
    };
    let total = whole * 100 + frac;
    Ok(if neg { -total } else { total })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SieAccount {
    pub code: String,
    pub name: String,
    pub sru_code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SieBalance {
    pub year_index: i32,
    pub account_code: String,
    pub amount_minor: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SieTrans {
    pub account_code: String,
    pub amount_minor: i64,
    pub trans_date: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SieVoucher {
    pub series: String,
    pub number: i64,
    pub date: String,
    pub text: String,
    pub reg_date: Option<String>,
    pub transactions: Vec<SieTrans>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SieDocument {
    pub company_name: String,
    pub org_number: String,
    pub currency: String,
    pub chart_type: String,
    pub fy_start: String,
    pub fy_end: String,
    pub accounts: Vec<SieAccount>,
    pub opening_balances: Vec<SieBalance>,
    pub closing_balances: Vec<SieBalance>,
    pub result_balances: Vec<SieBalance>,
    pub vouchers: Vec<SieVoucher>,
}

/// Render a full SIE 4E UTF-8 string (ready for CP437 conversion).
pub fn render_sie4e_utf8(doc: &SieDocument) -> String {
    let mut lines: Vec<String> = Vec::new();
    let gen_date = Utc::now().format("%Y%m%d").to_string();

    lines.push("#FLAGGA 0".to_string());
    lines.push("#FORMAT PC8".to_string());
    lines.push("#SIETYP 4".to_string());
    lines.push("#PROGRAM \"Koherent Ledger\" 0.1".to_string());
    lines.push(format!("#GEN {gen_date}"));
    lines.push(format!("#FNAMN {}", sie_quote(&doc.company_name)));
    if !doc.org_number.trim().is_empty() {
        lines.push(format!("#ORGNR {}", doc.org_number.trim()));
    }
    lines.push(format!(
        "#RAR 0 {} {}",
        format_sie_date(&doc.fy_start),
        format_sie_date(&doc.fy_end)
    ));
    let kptyp = if doc.chart_type.eq_ignore_ascii_case("bas2026") {
        "EUBAS97"
    } else {
        "BAS2026"
    };
    lines.push(format!("#KPTYP {kptyp}"));
    lines.push(format!("#VALUTA {}", doc.currency));
    lines.push(String::new());

    for acc in &doc.accounts {
        lines.push(format!("#KONTO {} {}", acc.code, sie_quote(&acc.name)));
        if !acc.sru_code.trim().is_empty() {
            lines.push(format!("#SRU {} {}", acc.code, acc.sru_code.trim()));
        }
    }
    lines.push(String::new());

    for ib in &doc.opening_balances {
        if ib.amount_minor != 0 {
            lines.push(format!(
                "#IB {} {} {}",
                ib.year_index,
                ib.account_code,
                format_minor_sie(ib.amount_minor)
            ));
        }
    }
    for ub in &doc.closing_balances {
        if ub.amount_minor != 0 {
            lines.push(format!(
                "#UB {} {} {}",
                ub.year_index,
                ub.account_code,
                format_minor_sie(ub.amount_minor)
            ));
        }
    }
    for res in &doc.result_balances {
        if res.amount_minor != 0 {
            lines.push(format!(
                "#RES {} {} {}",
                res.year_index,
                res.account_code,
                format_minor_sie(res.amount_minor)
            ));
        }
    }
    lines.push(String::new());

    for v in &doc.vouchers {
        let reg = v
            .reg_date
            .as_deref()
            .map(format_sie_date)
            .unwrap_or_else(|| format_sie_date(&v.date));
        lines.push(format!(
            "#VER {} {} {} {} {}",
            v.series,
            v.number,
            format_sie_date(&v.date),
            sie_quote(&v.text),
            reg
        ));
        lines.push("{".to_string());
        for t in &v.transactions {
            let td = t
                .trans_date
                .as_deref()
                .map(format_sie_date)
                .unwrap_or_else(|| format_sie_date(&v.date));
            lines.push(format!(
                "    #TRANS {} {{}} {} {} {}",
                t.account_code,
                format_minor_sie(t.amount_minor),
                td,
                sie_quote(&t.text)
            ));
        }
        lines.push("}".to_string());
    }

    let mut body = lines.join("\r\n");
    body.push_str("\r\n");
    body
}

pub fn render_sie4e_pc8(doc: &SieDocument) -> Vec<u8> {
    encode_cp437(&render_sie4e_utf8(doc))
}

/// Tokenize a single SIE line respecting quoted strings and `{...}` object lists.
fn tokenize_sie_line(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    let mut brace_depth = 0usize;

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            } else if c == '"' {
                in_quotes = false;
                tokens.push(std::mem::take(&mut cur));
            } else {
                cur.push(c);
            }
        } else if brace_depth > 0 {
            cur.push(c);
            if c == '{' {
                brace_depth += 1;
            } else if c == '}' {
                brace_depth -= 1;
                if brace_depth == 0 {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
        } else {
            match c {
                '"' => {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                    in_quotes = true;
                }
                '{' => {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                    cur.push('{');
                    brace_depth = 1;
                }
                c if c.is_whitespace() => {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(c),
            }
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// Parse a SIE 4E/4I file (raw CP437 or UTF-8 bytes) into a `SieDocument`.
pub fn parse_sie4(raw: &[u8]) -> Result<SieDocument> {
    let text = decode_sie_bytes(raw);
    let mut doc = SieDocument {
        company_name: String::new(),
        org_number: String::new(),
        currency: "SEK".to_string(),
        chart_type: "bas2026".to_string(),
        fy_start: String::new(),
        fy_end: String::new(),
        accounts: Vec::new(),
        opening_balances: Vec::new(),
        closing_balances: Vec::new(),
        result_balances: Vec::new(),
        vouchers: Vec::new(),
    };
    let mut sru_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut current_ver: Option<SieVoucher> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line == "{" {
            continue;
        }
        if line == "}" {
            if let Some(v) = current_ver.take() {
                doc.vouchers.push(v);
            }
            continue;
        }
        let toks = tokenize_sie_line(line);
        if toks.is_empty() {
            continue;
        }
        match toks[0].to_uppercase().as_str() {
            "#FNAMN" if toks.len() >= 2 => doc.company_name = toks[1].clone(),
            "#ORGNR" if toks.len() >= 2 => doc.org_number = toks[1].clone(),
            "#VALUTA" if toks.len() >= 2 => doc.currency = toks[1].clone(),
            "#KPTYP" if toks.len() >= 2 => doc.chart_type = toks[1].clone(),
            "#RAR" if toks.len() >= 4 && toks[1] == "0" => {
                doc.fy_start = parse_sie_date(&toks[2]);
                doc.fy_end = parse_sie_date(&toks[3]);
            }
            "#KONTO" if toks.len() >= 3 => {
                doc.accounts.push(SieAccount {
                    code: toks[1].clone(),
                    name: toks[2].clone(),
                    sru_code: String::new(),
                });
            }
            "#SRU" if toks.len() >= 3 => {
                sru_map.insert(toks[1].clone(), toks[2].clone());
            }
            "#IB" if toks.len() >= 4 => {
                let yi: i32 = toks[1].parse().unwrap_or(0);
                if yi == 0 {
                    doc.opening_balances.push(SieBalance {
                        year_index: yi,
                        account_code: toks[2].clone(),
                        amount_minor: parse_minor_sie(&toks[3])?,
                    });
                }
            }
            "#UB" if toks.len() >= 4 => {
                let yi: i32 = toks[1].parse().unwrap_or(0);
                if yi == 0 {
                    doc.closing_balances.push(SieBalance {
                        year_index: yi,
                        account_code: toks[2].clone(),
                        amount_minor: parse_minor_sie(&toks[3])?,
                    });
                }
            }
            "#RES" if toks.len() >= 4 => {
                let yi: i32 = toks[1].parse().unwrap_or(0);
                if yi == 0 {
                    doc.result_balances.push(SieBalance {
                        year_index: yi,
                        account_code: toks[2].clone(),
                        amount_minor: parse_minor_sie(&toks[3])?,
                    });
                }
            }
            "#VER" if toks.len() >= 4 => {
                if let Some(prev) = current_ver.take() {
                    doc.vouchers.push(prev);
                }
                let series = if toks[1].is_empty() {
                    "A".to_string()
                } else {
                    toks[1].clone()
                };
                let number: i64 = toks[2].parse().unwrap_or(0);
                let date = parse_sie_date(&toks[3]);
                let text = toks.get(4).cloned().unwrap_or_default();
                let reg_date = toks.get(5).map(|d| parse_sie_date(d));
                current_ver = Some(SieVoucher {
                    series,
                    number,
                    date,
                    text,
                    reg_date,
                    transactions: Vec::new(),
                });
            }
            "#TRANS" | "#RTRANS" | "#BTRANS" if toks.len() >= 4 => {
                if let Some(ref mut v) = current_ver {
                    let account_code = toks[1].clone();
                    // toks[2] is `{...}` object list
                    let amount_idx = if toks[2].starts_with('{') { 3 } else { 2 };
                    if toks.len() <= amount_idx {
                        bail!("malformed #TRANS line: {line}");
                    }
                    let amount_minor = parse_minor_sie(&toks[amount_idx])?;
                    let trans_date = toks
                        .get(amount_idx + 1)
                        .filter(|s| !s.is_empty())
                        .map(|d| parse_sie_date(d));
                    let text = toks.get(amount_idx + 2).cloned().unwrap_or_default();
                    v.transactions.push(SieTrans {
                        account_code,
                        amount_minor,
                        trans_date,
                        text,
                    });
                }
            }
            _ => {}
        }
    }
    if let Some(v) = current_ver.take() {
        doc.vouchers.push(v);
    }
    for acc in &mut doc.accounts {
        if let Some(sru) = sru_map.get(&acc.code) {
            acc.sru_code = sru.clone();
        }
    }
    Ok(doc)
}
