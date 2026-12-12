# The export this host calls.
EXPORT = "price"

# Host functions the rules may reach. A candidate whose `price` can reach anything else is
# rejected before it loads.
CAPABILITY_CEILING = ["host.coupon_percent", "host.audit"]


class Host:
    """The host side of interfaces/host.mr. A real host would look coupons up in its
    database."""

    def coupon_percent(self, code: str) -> int | None:
        return 20 if code == "SPRING20" else None

    def audit(self, message: str) -> None:
        print(f"audit: {message}")


def sample_args() -> list[Any]:
    """The order this demo prices, encoded by the typed bindings: two mugs, Gold, a coupon."""
    order = bindings.Order(
        id="O-1001",
        tier=bindings.Tier.GOLD,
        country="DE",
        lines=[bindings.Line(sku="MUG-01", quantity=2, unit_cents=1250)],
        coupon="SPRING20",
    )
    return [order.to_morrow()]


def describe(value: Any) -> str:
    """Decode the quote with the typed bindings."""
    quote = bindings.decode_price_return(value)
    return (
        f"total {quote.total} cents (subtotal {quote.subtotal}, "
        f"discount {quote.discount}, shipping {quote.shipping})"
    )
