//! Saltar opening, ending y resumen con [AniSkip](https://aniskip.com), base de
//! datos colaborativa de anime indexada por id de MyAnimeList. El id de MAL se
//! busca por el título (romaji, como en jkanime) con [Jikan](https://jikan.moe)
//! o, si no responde, con [AniList](https://anilist.co).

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

/// Id de MyAnimeList de un anime por su título: Jikan y, si no responde o no
/// lo encuentra, AniList.
pub async fn mal_id(client: &reqwest::Client, title: &str, slug: &str) -> Result<Option<u64>> {
    let jikan = async {
        let v: Value = client
            .get(format!("{JIKAN}/anime"))
            .query(&[("q", title), ("limit", "8")])
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .await
            .context("Jikan no responde")?
            .error_for_status()?
            .json()
            .await?;
        anyhow::Ok(pick_mal(&v, title, slug))
    };
    let jikan_err = match jikan.await {
        Ok(Some(id)) => return Ok(Some(id)),
        Ok(None) => None,
        Err(e) => Some(e),
    };
    match anilist_mal_id(client, title, slug).await {
        Ok(Some(id)) => Ok(Some(id)),
        Ok(None) => Ok(None),
        Err(e) => match jikan_err {
            Some(j) => Err(anyhow::anyhow!("{j:#} · AniList: {e:#}")),
            None => Ok(None),
        },
    }
}

pub const ANILIST: &str = "https://graphql.anilist.co";

/// Respuesta de AniList → id de MAL (título exacto si lo hay, si no el primero).
pub fn pick_anilist(v: &Value, title: &str, slug: &str) -> Option<u64> {
    let items = v.pointer("/data/Page/media")?.as_array()?;
    let want = [norm(title), norm(&slug.replace('-', " "))];
    let titles = |it: &Value| -> Vec<String> {
        let mut t: Vec<String> = ["romaji", "english", "native"].iter().filter_map(|k| it.pointer(&format!("/title/{k}")).and_then(Value::as_str)).map(norm).collect();
        if let Some(a) = it.get("synonyms").and_then(Value::as_array) {
            t.extend(a.iter().filter_map(Value::as_str).map(norm));
        }
        t
    };
    let with_id: Vec<&Value> = items.iter().filter(|i| i.get("idMal").and_then(Value::as_u64).is_some()).collect();
    with_id
        .iter()
        .find(|it| titles(it).iter().any(|t| !t.is_empty() && want.contains(t)))
        .or_else(|| with_id.first())
        .and_then(|it| it.get("idMal").and_then(Value::as_u64))
}

async fn anilist_mal_id(client: &reqwest::Client, title: &str, slug: &str) -> Result<Option<u64>> {
    let q = "query($s:String){Page(perPage:8){media(search:$s,type:ANIME){idMal title{romaji english native} synonyms}}}";
    let v: Value = client
        .post(ANILIST)
        .json(&serde_json::json!({ "query": q, "variables": { "s": title } }))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .context("AniList no responde")?
        .error_for_status()?
        .json()
        .await?;
    Ok(pick_anilist(&v, title, slug))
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

/// Otros títulos (inglés y romaji) del anime en AniList, para buscarlo en
/// Trakt cuando el nombre de jkanime no aparece.
pub fn pick_titles(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(it) = v.pointer("/data/Page/media").and_then(Value::as_array).and_then(|a| a.first()) {
        for k in ["english", "romaji"] {
            if let Some(t) = it.pointer(&format!("/title/{k}")).and_then(Value::as_str) {
                let t = t.trim().to_string();
                if !t.is_empty() && !out.contains(&t) {
                    out.push(t);
                }
            }
        }
    }
    out
}

pub async fn anilist_titles(client: &reqwest::Client, title: &str) -> Result<Vec<String>> {
    let q = "query($s:String){Page(perPage:1){media(search:$s,type:ANIME){title{romaji english}}}}";
    let v: Value = client
        .post(ANILIST)
        .json(&serde_json::json!({ "query": q, "variables": { "s": title } }))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .context("AniList no responde")?
        .error_for_status()?
        .json()
        .await?;
    Ok(pick_titles(&v))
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
    fn picks_anilist() {
        let v = json!({ "data": { "Page": { "media": [
            { "idMal": null, "title": { "romaji": "Sozai Saishuka no Isekai Ryokouki" } },
            { "idMal": 59999, "title": { "romaji": "Sozai Saishuka no Isekai Ryokouki", "english": "A Gatherer's Adventure in Isekai" }, "synonyms": [] }
        ] } } });
        assert_eq!(pick_anilist(&v, "Sozai Saishuka no Isekai Ryokouki", "sozai-saishuka-no-isekai-ryokouki"), Some(59999));
    }

    #[test]
    fn titles() {
        let v = serde_json::json!({"data":{"Page":{"media":[{"title":{"romaji":"Genjitsu Shugi Yuusha no Oukoku Saikenki","english":"How a Realist Hero Rebuilt the Kingdom"}}]}}});
        assert_eq!(pick_titles(&v), vec!["How a Realist Hero Rebuilt the Kingdom".to_string(), "Genjitsu Shugi Yuusha no Oukoku Saikenki".to_string()]);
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
