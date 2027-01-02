//! Whether it has helped to keep a conversation in the model's cache, for whoever sees what that has cost.

use sepulkit_core::{
    agent::{Kept, NextRequest},
    message::{Cost, Usage},
};
use sepulkit_link::extension::UseOfKeeping;

use crate::show;

/// `saved` says what such a request has saved by what it has found in the cache. Its model may be unknown.
pub fn use_of(
    times: &[Kept],
    saved: impl Fn(Option<&str>, &Usage) -> Option<Cost>,
) -> Option<UseOfKeeping> {
    let those = |helped| {
        let is_it = move |time: &&Kept| time.has_helped() == Some(helped);
        times.iter().filter(is_it)
    };
    let (helped, in_vain) = (those(true), those(false));
    let saved = |next: &NextRequest| saved(next.model.as_deref(), &next.usage?);
    // If one of them is unknown, the sum of the others would be too little.
    let all = helped.clone().map(|time| saved(time.next.as_ref()?));
    let all: Option<Vec<_>> = all.collect();
    let open = times.last().filter(|time| time.next.is_none());
    let known = UseOfKeeping {
        helped: helped.count(),
        saved: all.and_then(sum),
        in_vain: in_vain.clone().count(),
        cost_in_vain: sum(in_vain.filter_map(|time| time.cost)),
        cost_for_next: sum(open.and_then(|time| time.cost)),
    };
    (known.helped + known.in_vain > 0).then_some(known)
}

fn sum(costs: impl IntoIterator<Item = Cost>) -> Option<sepulkit_link::extension::Cost> {
    let all = costs.into_iter().reduce(|all, more| all + more);
    all.map(show::cost)
}

#[cfg(test)]
mod tests {
    use sepulkit_core::{
        agent::{Entry, Record, TimesKept},
        id::RequestId,
        message::{AssistantMessage, StopReason},
        model::{CachePrices, ModelInfo, PriceStep},
        time::Timestamp,
    };
    use uuid::Builder;

    use super::*;

    /// A request is sent after so many minutes.
    fn sent(minutes: u64) -> (RequestId, Timestamp) {
        let at = 1_800_000_000_000 + minutes * 60_000;
        let id = Builder::from_unix_timestamp_millis(at, &[0; 10]);
        (RequestId(id.into_uuid()), Timestamp(at))
    }

    fn used(cache_read: u64) -> Option<Usage> {
        Some(Usage {
            input: 600_000,
            cache_read,
            cost: Some(Cost::credits(30)),
            ..Usage::default()
        })
    }

    fn kept(minutes: u64) -> Entry {
        let (request, at) = sent(minutes);
        let (turn, failure) = Default::default();
        let record = Record::Refreshed {
            request,
            turn,
            usage: used(600_000),
            failure,
        };
        Entry { at, record }
    }

    fn replied(minutes: u64, model: &str, cache_read: u64) -> Entry {
        let (request, at) = sent(minutes);
        let reply = AssistantMessage {
            model: model.into(),
            parts: Vec::new(),
            native: None,
            stop: StopReason::EndTurn,
            usage: used(cache_read),
        };
        let (calls, thinking, pictures) = Default::default();
        let record = Record::Replied {
            request,
            reply,
            calls,
            thinking,
            pictures,
        };
        Entry { at, record }
    }

    #[test]
    fn each_time_has_saved_something_or_was_for_nothing() {
        let claude = ModelInfo {
            id: "claude".into(),
            name: "Claude".into(),
            vendor: "v".into(),
            max_input_tokens: 1_000_000,
            max_output_tokens: 1_000,
            max_request_bytes: None,
            efforts: Vec::new(),
            accepts_images: true,
            accepts_audio: false,
            price_step: Some(PriceStep {
                tokens: 200_000,
                input: 2.0,
                output: 1.5,
            }),
            cache_minutes: Some(60),
            cache_minutes_from_start: None,
            cache_renews: true,
            short_cache_minutes: None,
            new_effort_price: None,
            cache_prices: Some(CachePrices {
                found: Cost::credits(50),
                forgotten: Cost::credits(1_000),
            }),
            token_prices: None,
        };
        let look = |entries: &[Entry]| {
            let mut times = TimesKept::default();
            entries.iter().for_each(|entry| times.see(entry));
            let of = |model: Option<&str>| (model? == claude.id).then_some(&claude);
            use_of(&times.all(), |model, used| of(model)?.saved_by_cache(used))
        };
        let cost = |nanos| Some(show::cost(Cost::credits(nanos)));

        assert_eq!(look(&[kept(57)]), None);
        let mut entries = vec![
            kept(57),
            replied(91, "claude", 590_000),
            kept(150),
            kept(207),
            replied(700, "claude", 12_000),
            kept(760),
        ];
        let saved = Cost {
            is_estimate: true,
            ..Cost::credits(590_000 * 950 * 2)
        };
        let expected = UseOfKeeping {
            helped: 1,
            saved: Some(show::cost(saved)),
            in_vain: 1,
            cost_in_vain: cost(60),
            cost_for_next: cost(30),
        };
        assert_eq!(look(&entries), Some(expected.clone()));
        // Nobody knows the price of this one any more.
        entries.push(replied(800, "gone", 600_000));
        let expected = UseOfKeeping {
            helped: 2,
            saved: None,
            cost_for_next: None,
            ..expected
        };
        assert_eq!(look(&entries), Some(expected));
    }
}
