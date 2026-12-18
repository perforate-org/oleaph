//! What the measuring examples share: the questions file and nDCG.

use std::collections::BTreeMap;

use serde_json::Value;

/// How many of an order nDCG counts.
pub(crate) const CUT: usize = 10;

/// One question as the file gives it.
pub(crate) struct Asked {
    pub text: String,
    pub passages: Vec<(String, Option<String>, String)>,
    pub grades: BTreeMap<String, f64>,
}

/// The question on `line`, or `None` when it is not one.
pub(crate) fn read_asked(line: &str) -> Option<Asked> {
    let value: Value = serde_json::from_str(line).ok()?;
    let passages = value
        .get("passages")?
        .as_array()?
        .iter()
        .map(|passage| {
            Some((
                passage.get("id")?.as_str()?.to_owned(),
                passage
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                passage.get("text")?.as_str()?.to_owned(),
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    let grades = value
        .get("grades")?
        .as_object()?
        .iter()
        .map(|(id, grade)| Some((id.clone(), grade.as_f64()?)))
        .collect::<Option<BTreeMap<_, _>>>()?;
    Some(Asked {
        text: value.get("question")?.as_str()?.to_owned(),
        passages,
        grades,
    })
}

/// nDCG@[`CUT`] of `order`, ids best first, against `grades`; an id
/// that comes again counts only where it came first.
pub(crate) fn ndcg(order: &[&str], grades: &BTreeMap<String, f64>) -> f64 {
    let gain = |rank: usize, grade: f64| (grade.exp2() - 1.0) / (rank as f64 + 2.0).log2();
    let mut seen = std::collections::BTreeSet::new();
    let dcg: f64 = order
        .iter()
        .filter(|id| seen.insert(**id))
        .take(CUT)
        .enumerate()
        .map(|(rank, id)| gain(rank, grades.get(*id).copied().unwrap_or(0.0)))
        .sum();
    let mut ideal: Vec<f64> = grades.values().copied().collect();
    ideal.sort_by(|left, right| right.total_cmp(left));
    let best: f64 = ideal
        .iter()
        .take(CUT)
        .enumerate()
        .map(|(rank, grade)| gain(rank, *grade))
        .sum();
    if best > 0.0 { dcg / best } else { 0.0 }
}
