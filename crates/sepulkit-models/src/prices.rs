//! What tokens cost.

use sepulkit_core::{
    message::Cost,
    model::{CachePrices, PriceStep},
};

/// What tokens cost by the list of somebody, in the unit of that list. `None` where it says nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Prices {
    pub input: Option<f64>,
    pub output: Option<f64>,
    /// What the server finds in its cache.
    pub cached: Option<f64>,
    /// What it puts in there. Claude has two prices for that, and the second one is for an hour.
    pub written: Option<f64>,
    pub written_for_an_hour: Option<f64>,
}

impl Prices {
    /// `above` is what the tokens of a request cost that has more than so many of them.
    pub fn step(&self, tokens: u64, above: &Prices) -> Option<PriceStep> {
        let times = |normal: Option<f64>, above: Option<f64>| {
            let normal = normal.filter(|normal| *normal > 0.0)?;
            Some(above? / normal)
        };
        let input = [
            times(self.input, above.input),
            times(self.cached, above.cached),
            times(self.written, above.written),
            times(self.written_for_an_hour, above.written_for_an_hour),
        ];
        let input = input.into_iter().flatten().fold(1.0, f64::max);
        let output = times(self.output, above.output).unwrap_or(1.0);
        let step = PriceStep {
            tokens,
            input,
            output,
        };
        (input > 1.0 || output > 1.0).then_some(step)
    }

    /// If a server doesn't find something in its cache, our requests put it there again. With many
    /// models, that costs more than only reading it. `cost` is what a token costs at a price.
    pub fn of_cache(&self, cost: impl Fn(f64) -> Option<Cost>) -> Option<CachePrices> {
        let writes = [self.written, self.written_for_an_hour];
        let new = writes.into_iter().flatten().fold(self.input?, f64::max);
        let (found, forgotten) = (cost(self.cached?)?, cost(new)?);
        (forgotten.nanos > found.nanos).then_some(CachePrices { found, forgotten })
    }
}

/// How much more a token costs that the server doesn't find in its cache.
pub(crate) fn of_forgetting(prices: CachePrices) -> Cost {
    prices.forgotten.saturating_sub(prices.found)
}
