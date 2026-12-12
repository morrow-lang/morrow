/// The export this host calls.
const EXPORT: &str = "price";

/// Host functions the rules may reach. A candidate whose `price` can reach anything else is
/// rejected before it loads.
const CAPABILITY_CEILING: &[bindings::Capability] = &[
    bindings::Capability::CouponPercent,
    bindings::Capability::Audit,
];

/// The host side of `interfaces/host.mr`. A real host would look coupons up in its database.
struct Host;

impl bindings::Externs for Host {
    fn coupon_percent(
        &mut self,
        _ctx: &mut morrow::HostCtx<'_>,
        code: String,
    ) -> Result<Option<i64>, morrow::HostError> {
        Ok((code == "SPRING20").then_some(20))
    }

    fn audit(
        &mut self,
        _ctx: &mut morrow::HostCtx<'_>,
        message: String,
    ) -> Result<(), morrow::HostError> {
        println!("audit: {message}");
        Ok(())
    }
}

/// The order this demo prices: two mugs for a Gold customer with a coupon.
fn sample_request() -> Result<Vec<HostValue>, morrow::ValueConversionError> {
    let order = bindings::Order {
        id: "O-1001".to_owned(),
        tier: bindings::Tier::Gold,
        country: "DE".to_owned(),
        lines: vec![bindings::Line {
            sku: "MUG-01".to_owned(),
            quantity: 2,
            unit_cents: 1250,
        }],
        coupon: Some("SPRING20".to_owned()),
    };
    Ok(vec![morrow::IntoValue::into_value(order)?])
}

/// Decode the quote with the typed bindings.
fn describe(value: &HostValue) -> Result<String, morrow::ValueConversionError> {
    let quote = bindings::decode_price_return(value)?;
    Ok(format!(
        "total {} cents (subtotal {}, discount {}, shipping {})",
        quote.total, quote.subtotal, quote.discount, quote.shipping
    ))
}
