//! What a reply has probably cost that had to make way. A server says that only at the end of a
//! reply, so nobody ever hears it.
//!
//! It counts in full, although nobody knows what the server really charges. Limits of what something
//! may cost have to hold in any case.

use sepulkit_core::{
    message::{Cost, Usage},
    model::{CachePrices, Expected},
};

use crate::access::Model;

/// `told` is what's known: how much the model has written, and with some servers how large the request
/// was. With `short_cache`, the server only has to keep that for a short time.
pub(crate) fn complete(told: Usage, expected: Expected, model: &Model, short_cache: bool) -> Usage {
    let usage = match told.input {
        0 => Usage {
            input: expected.input,
            cache_read: expected.cached,
            ..told
        },
        _ => told,
    };
    Usage {
        cost: cost(&usage, model, short_cache),
        ..usage
    }
}

/// `None` if nobody knows the prices.
fn cost(usage: &Usage, model: &Model, short_cache: bool) -> Option<Cost> {
    let without_cache = |price| CachePrices {
        found: price,
        forgotten: price,
    };
    let input = model.info.cache_prices;
    let input = input.or(model.input_price.map(without_cache))?;
    let short = model.short_cache_price.filter(|_| short_cache);
    let written = short.unwrap_or(input.forgotten);
    let output = model.output_price?;
    let step = model.info.price_step;
    let step = step.filter(|step| usage.input > step.tokens);
    let (more_in, more_out) = step.map_or((1.0, 1.0), |step| (step.input, step.output));
    let of = |tokens: u64, price: Cost, times: f64| tokens as f64 * price.nanos as f64 * times;
    let new = usage.input.saturating_sub(usage.cache_read);
    let nanos = of(usage.cache_read, input.found, more_in)
        + of(new, written, more_in)
        + of(usage.output, output, more_out);
    Some(Cost {
        nanos: nanos as u64,
        is_estimate: true,
        ..output
    })
}
