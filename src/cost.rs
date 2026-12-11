use crate::{
    project,
    providers::{Provider, Usage},
    storage,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostStage {
    Separation,
    Transcription,
    Translation,
    Dubbing,
    Unclassified,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct GeminiRates {
    pub input_per_million_usd: f64,
    pub output_per_million_usd: f64,
    pub cached_input_per_million_usd: Option<f64>,
}

#[derive(Debug, Default, Serialize)]
pub struct StageCost {
    pub requests: usize,
    pub reported_usd: f64,
    pub estimated_usd: f64,
    pub unknown_requests: usize,
}

#[derive(Debug, Serialize)]
pub struct CostReport {
    pub project: String,
    pub currency: &'static str,
    pub total_api_cost_usd: Option<f64>,
    pub recorded_subtotal_usd: f64,
    pub reported_usd: f64,
    pub estimated_usd: f64,
    pub unknown_requests: usize,
    pub stages: BTreeMap<CostStage, StageCost>,
}

pub fn report(path: &Path) -> Result<CostReport> {
    let project = project::open(path)?;
    let usage: BTreeMap<String, Usage> = storage::load_or_default(&path.join("usage.json"))?;
    let mut stages: BTreeMap<_, StageCost> = [
        CostStage::Transcription,
        CostStage::Translation,
        CostStage::Dubbing,
    ]
    .into_iter()
    .map(|stage| (stage, StageCost::default()))
    .collect();
    for entry in usage.values() {
        let total = stages
            .entry(entry.stage.unwrap_or(CostStage::Unclassified))
            .or_default();
        total.requests += 1;
        match entry.provider {
            Provider::OpenRouter => match price(entry.metrics["cost"].as_f64()) {
                Some(cost) => total.reported_usd += cost,
                None => total.unknown_requests += 1,
            },
            Provider::Gemini | Provider::Byteplus | Provider::Assemblyai => {
                match price(entry.estimated_usd) {
                    Some(cost) => total.estimated_usd += cost,
                    None => total.unknown_requests += 1,
                }
            }
        }
    }
    let reported_usd = stages.values().map(|stage| stage.reported_usd).sum();
    let estimated_usd = stages.values().map(|stage| stage.estimated_usd).sum();
    let unknown_requests = stages
        .values()
        .map(|stage| stage.unknown_requests)
        .sum::<usize>();
    let recorded_subtotal_usd = reported_usd + estimated_usd;
    Ok(CostReport {
        project: project.name,
        currency: "USD",
        total_api_cost_usd: (unknown_requests == 0).then_some(recorded_subtotal_usd),
        recorded_subtotal_usd,
        reported_usd,
        estimated_usd,
        unknown_requests,
        stages,
    })
}

pub(crate) fn estimate_gemini(
    model: &str,
    metrics: &Value,
    rates: Option<GeminiRates>,
    request_time: u64,
    stage: CostStage,
) -> Option<f64> {
    let rates = rates.or_else(|| standard_rates(model, request_time))?;
    let input_rate = price(Some(rates.input_per_million_usd))?;
    let output_rate = price(Some(rates.output_per_million_usd))?;
    let (input, output, cached) = match stage {
        CostStage::Transcription | CostStage::Translation => (
            metrics["promptTokenCount"].as_u64()?,
            metrics["candidatesTokenCount"]
                .as_u64()?
                .checked_add(metrics["thoughtsTokenCount"].as_u64().unwrap_or(0))?,
            metrics["cachedContentTokenCount"].as_u64().unwrap_or(0),
        ),
        CostStage::Dubbing => (
            metrics["total_input_tokens"].as_u64()?,
            metrics["total_output_tokens"].as_u64()?,
            metrics["total_cached_tokens"].as_u64().unwrap_or(0),
        ),
        _ => return None,
    };
    let cached_usd = if cached > 0 {
        cached as f64 * price(rates.cached_input_per_million_usd)?
    } else {
        0.0
    };
    price(Some(
        (input.checked_sub(cached)? as f64 * input_rate + output as f64 * output_rate + cached_usd)
            / 1_000_000.0,
    ))
}

// Gemini Developer API standard paid rates, including the published 2026 promotion.
fn standard_rates(model: &str, request_time: u64) -> Option<GeminiRates> {
    let discount = if request_time < 1_798_761_600 {
        0.5
    } else {
        1.0
    };
    let (input, output, cached) = match model {
        "gemini-3.8-flash" => (1.50, 7.50, Some(0.15)),
        "gemini-3.8-flash-tts" => (1.00, 18.00, None),
        _ => return None,
    };
    Some(GeminiRates {
        input_per_million_usd: input * discount,
        output_per_million_usd: output * discount,
        cached_input_per_million_usd: cached.map(|rate| rate * discount),
    })
}

fn price(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::{CostStage, estimate_gemini};
    use serde_json::json;

    #[test]
    fn estimates_paid_gemini_rates_from_the_reported_tokens() {
        let transcription = json!({
            "promptTokenCount": 1000,
            "cachedContentTokenCount": 200,
            "candidatesTokenCount": 20,
            "thoughtsTokenCount": 80
        });
        let cost = estimate_gemini(
            "gemini-3.8-flash",
            &transcription,
            None,
            1_798_761_599,
            CostStage::Transcription,
        )
        .unwrap();
        assert!((cost - 0.00099).abs() < 1e-12);
        let speech = json!({"total_input_tokens": 20, "total_output_tokens": 250});
        let cost = estimate_gemini(
            "gemini-3.8-flash-tts",
            &speech,
            None,
            1_798_761_600,
            CostStage::Dubbing,
        )
        .unwrap();
        assert!((cost - 0.00452).abs() < 1e-12);
        assert!(
            estimate_gemini(
                "custom-model",
                &speech,
                None,
                1_798_761_600,
                CostStage::Dubbing
            )
            .is_none()
        );
    }
}
