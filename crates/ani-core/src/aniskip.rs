//! Saltar opening, ending y resumen con [AniSkip](https://aniskip.com), base de
//! datos colaborativa de anime indexada por id de MyAnimeList. El id de MAL se
//! busca por el título (romaji, como en jkanime) con [Jikan](https://jikan.moe).

use anyhow::{Context, Result};
use serde_json::Value;

use crate::introdb::{Segment, Segments};

pub const API: &str = "https://api.aniskip.com/v2";
pub const JIKAN: &str = "https://api.jikan.moe/v4";

fn norm(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Elige el id de MAL de una respuesta de búsqueda de Jikan: primero un título
/// que coincida exactamente (cualquier variante), si no el primer resultado.
pub fn pick_mal(v: &Value, title: &str, slug: &str) -> Option<u64> {
    let items = v.get("data")?.as_array()?;
    let want = [norm(title), norm(&slug.replace('-', " "))];
    let titles = |it: &Value| -> Vec<String> {
        let mut t: Vec<String> = ["title", "title_english", "title_japanese"].iter().filter_map(|k| it.get(*k).and_then(Value::as_str)).map(norm).collect();
        if let Some(a) = it.get("titles").and_then(Value::as_array) {
            t.extend(a.iter().filter_map(|x| x.get("title").and_then(Value::as_str)).map(norm));
        }
        if let Some(a) = it.get("title_synonyms").and_then(Value::as_array) {
            t.extend(a.iter().filter_map(Value::as_str).map(norm));
        }
        t
    };
    items
        .iter()
        .find(|it| titles(it).iter().any(|t| !t.is_empty() && want.contains(t)))
        .or_else(|| items.first())
        .and_then(|it| it.get("mal_id").and_then(Value::as_u64))
}

/// Id de MyAnimeList de un anime por su título.
pub async fn mal_id(client: &reqwest::Client, title: &str, slug: &str) -> Result<Option<u64>> {
    let v: Value = client
        .get(format!("{JIKAN}/anime"))
        .query(&[("q", title), ("limit", "8")])
        .send()
        .await
        .context("no se pudo contactar con Jikan (MyAnimeList)")?
        .error_for_status()?
        .json()
        .await?;
    Ok(pick_mal(&v, title, slug))
}

pub fn parse(v: &Value) -> Segments {
    let mut out = Segments::default();
    for r in v.get("results").and_then(Value::as_array).into_iter().flatten() {
        let (Some(s), Some(e)) = (r.pointer("/interval/startTime").and_then(Value::as_f64), r.pointer("/interval/endTime").and_then(Value::as_f64)) else { continue };
        if e <= s {
            continue;
        }
        let seg = Some(Segment { start: s, end: e });
        match r.get("skipType").and_then(Value::as_str).unwrap_or("") {
            "op" | "mixed-op" if out.intro.is_none() => out.intro = seg,
            "ed" | "mixed-ed" if out.outro.is_none() => out.outro = seg,
            "recap" if out.recap.is_none() => out.recap = seg,
            _ => {}
        }
    }
    out
}

/// Segmentos de un episodio (numeración de MAL, que coincide con la de jkanime).
pub async fn segments(client: &reqwest::Client, mal: u64, episode: u32) -> Result<Segments> {
    let url = format!("{API}/skip-times/{mal}/{episode}?types[]=op&types[]=ed&types[]=mixed-op&types[]=mixed-ed&types[]=recap&episodeLength=0");
    let resp = client.get(url).send().await.context("no se pudo contactar con AniSkip")?;
    if resp.status().as_u16() == 404 {
        return Ok(Segments::default());
    }
    let v: Value = resp.error_for_status()?.json().await?;
    Ok(parse(&v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses() {
        let v = json!({ "found": true, "results": [
            { "interval": { "startTime": 85.2, "endTime": 175.0 }, "skipType": "op", "skipId": "a", "episodeLength": 1420.0 },
            { "interval": { "startTime": 1300.0, "endTime": 1390.0 }, "skipType": "ed", "skipId": "b", "episodeLength": 1420.0 }
        ]});
        let s = parse(&v);
        assert_eq!(s.intro, Some(Segment { start: 85.2, end: 175.0 }));
        assert_eq!(s.outro, Some(Segment { start: 1300.0, end: 1390.0 }));
        assert!(s.recap.is_none());
    }

    #[test]
    fn picks_exact_title() {
        let v = json!({ "data": [
            { "mal_id": 1, "title": "Sousou no Frieren Movie" },
            { "mal_id": 52991, "title": "Sousou no Frieren", "title_english": "Frieren: Beyond Journey's End" }
        ]});
        assert_eq!(pick_mal(&v, "Sousou no Frieren", "sousou-no-frieren"), Some(52991));
        assert_eq!(pick_mal(&v, "Otra cosa", "otra"), Some(1));
    }
}
