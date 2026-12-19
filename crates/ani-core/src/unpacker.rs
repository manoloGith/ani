//! Desempaquetador de scripts `eval(function(p,a,c,k,e,d){...})` (P.A.C.K.E.R.),
//! usado por muchos hosts de vídeo (StreamWish, Filemoon, VidHide…).

use std::sync::LazyLock;

use regex::Regex;

static RE_PACKED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)\}\s*\(\s*'((?:[^'\\]|\\.)*)'\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*'((?:[^'\\]|\\.)*)'\s*\.split\(\s*'\|'\s*\)"#).unwrap()
});
static RE_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\w+\b").unwrap());

const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

fn decode_base(word: &str, radix: u32) -> Option<usize> {
    if radix <= 36 {
        return usize::from_str_radix(&word.to_ascii_lowercase(), radix).ok();
    }
    let mut n: usize = 0;
    for b in word.bytes() {
        let d = ALPHABET.iter().position(|&c| c == b)?;
        if d as u32 >= radix {
            return None;
        }
        n = n.checked_mul(radix as usize)?.checked_add(d)?;
    }
    Some(n)
}

/// Devuelve todos los scripts empaquetados de `html`, ya desempaquetados.
pub fn unpack_all(html: &str) -> Vec<String> {
    RE_PACKED
        .captures_iter(html)
        .filter_map(|cap| {
            let payload = cap[1].replace("\\'", "'").replace("\\\\", "\\");
            let radix: u32 = cap[2].parse().ok()?;
            let count: usize = cap[3].parse().ok()?;
            let words: Vec<&str> = cap.get(4)?.as_str().split('|').collect();
            if words.len() < count.min(words.len()) {
                return None;
            }
            let out = RE_WORD.replace_all(&payload, |m: &regex::Captures| {
                let w = &m[0];
                match decode_base(w, radix) {
                    Some(i) if i < words.len() && !words[i].is_empty() => words[i].to_string(),
                    _ => w.to_string(),
                }
            });
            Some(out.into_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks() {
        let packed = r#"eval(function(p,a,c,k,e,d){while(c--)if(k[c])p=p.replace(new RegExp('\\b'+c.toString(a)+'\\b','g'),k[c]);return p}('0 1={2:"3://4.5/6.7"}',8,8,'var|player|file|https|cdn|com|master|m3u8'.split('|'),0,{}))"#;
        let out = unpack_all(packed);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0], r#"var player={file:"https://cdn.com/master.m3u8"}"#);
    }
}
