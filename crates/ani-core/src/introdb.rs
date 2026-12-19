//! Saltar intro, resumen y créditos con [IntroDB](https://introdb.app),
//! base de datos colaborativa (lectura sin clave) indexada por id de IMDb.

use anyhow::{bail, Result};
use serde::Serialize;
use serde_json::Value;

pub const API: &str = "https://api.introdb.app";

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Segments {
    pub intro: Option<Segment>,
    pub recap: Option<Segment>,
    pub outro: Option<Segment>,
}

fn seg(v: &Value, key: &str) -> Option<Segment> {
    let s = v.get(key).filter(|s| s.is_object())?;
    let num = |a: &str, b: &str| -> Option<f64> {
        s.get(a).and_then(Value::as_f64).or_else(|| s.get(b).and_then(Value::as_f64).map(|ms| ms / 1000.0))
    };
    let start = num("start_sec", "start_ms").unwrap_or(0.0);
    // Un final ausente significa "hasta el final del vídeo" (créditos).
    let end = num("end_sec", "end_ms").unwrap_or(f64::MAX);
    (end > start).then_some(Segment { start, end: if end == f64::MAX { -1.0 } else { end } })
}

pub fn parse(v: &Value) -> Segments {
    Segments { intro: seg(v, "intro"), recap: seg(v, "recap"), outro: seg(v, "outro") }
}

/// Segmentos de un episodio (o de una película si `season` es `None`).
pub async fn segments(client: &reqwest::Client, imdb: &str, season: Option<u32>, episode: Option<u32>) -> Result<Segments> {
    let mut q: Vec<(&str, String)> = vec![("imdb_id", imdb.to_string())];
    match (season, episode) {
        (Some(s), Some(e)) => {
            q.push(("season", s.to_string()));
            q.push(("episode", e.to_string()));
        }
        _ => q.push(("is_movie", "true".into())),
    }
    let resp = client.get(format!("{API}/segments")).query(&q).send().await?;
    if resp.status().as_u16() == 404 {
        return Ok(Segments::default());
    }
    if !resp.status().is_success() {
        bail!("IntroDB respondió {}", resp.status());
    }
    Ok(parse(&resp.json().await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        let v: Value = serde_json::from_str(r#"{"imdb_id":"tt1","season":1,"episode":1,
            "intro":{"start_sec":62.5,"end_sec":151.0,"start_ms":62500,"end_ms":151000,"confidence":0.9},
            "recap":null,"outro":{"start_ms":1300000,"end_ms":null},"no_intro":false}"#).unwrap();
        let s = parse(&v);
        assert_eq!(s.intro, Some(Segment { start: 62.5, end: 151.0 }));
        assert_eq!(s.recap, None);
        assert_eq!(s.outro, Some(Segment { start: 1300.0, end: -1.0 }));
    }
}
