//! What a reply has probably cost, if its server doesn't say it.
//!
//! Some never do, and then it's the number of its tokens by the price list. All others say it only at the end of
//! a reply. So if that has to make way, nobody ever hears it. It counts in full, although nobody knows what the
//! server really charges. Limits of what something may cost have to hold in any case.

use sepulkit_core::{
    message::{Cost, Usage},
    model::{CachePrices, Expected},
};

use crate::access::Model;

/// `told` is what's known: how much the model has written, and with some servers how large the request
/// was. With `short_cache`, the server only has to keep that for a short time.
pub(crate) fn complete(told: Usage, expected: Expected, model: &Model, short_cache: bool) -> Usage {
    // OpenRouter doesn't know either how much of it was in the cache, and then it takes the normal price for all.
    let (is_unknown, is_dear) = (told.input == 0, model.is_sent_on());
    let usage = match is_unknown {
        true => Usage {
            input: expected.input,
            cache_read: if is_dear { 0 } else { expected.cached },
            ..told
        },
        false => told,
    };
    let written = match is_unknown && is_dear {
        true => 0,
        false => usage.input.saturating_sub(usage.cache_read),
    };
    Usage {
        cost: cost(&usage, model, short_cache, written),
        ..usage
    }
}

/// What a complete reply costs by the price list. `None` if nobody knows the prices.
pub(crate) fn by_list(usage: &Usage, model: &Model, short_cache: bool) -> Option<Cost> {
    cost(usage, model, short_cache, usage.cache_write)
}

/// `None` if nobody knows the prices. So many of the tokens are new to the server's cache.
fn cost(usage: &Usage, model: &Model, short_cache: bool, written: u64) -> Option<Cost> {
    let without_cache = |price| CachePrices {
        found: price,
        forgotten: price,
    };
    let input = model.info.cache_prices;
    let input = input.or(model.input_price.map(without_cache))?;
    let short = model.short_cache_price.filter(|_| short_cache);
    let writing = short.unwrap_or(input.forgotten);
    let reading = model.input_price.unwrap_or(writing);
    let output = model.output_price?;
    let step = model.info.price_step;
    let step = step.filter(|step| usage.input > step.tokens);
    let (more_in, more_out) = step.map_or((1.0, 1.0), |step| (step.input, step.output));
    let of = |tokens: u64, price: Cost, times: f64| price.times(tokens as f64 * times);
    let others = usage.input.saturating_sub(usage.cache_read + written);
    let cost = of(usage.cache_read, input.found, more_in)
        + of(written, writing, more_in)
        + of(others, reading, more_in)
        + of(usage.output, output, more_out);
    Some(Cost {
        is_estimate: true,
        ..cost
    })
}
