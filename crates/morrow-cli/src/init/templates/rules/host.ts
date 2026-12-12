/** The export this host calls. */
const EXPORT = "price";

/**
 * Host functions the rules may reach. A candidate whose `price` can reach anything else is
 * rejected before it loads.
 */
const CAPABILITY_CEILING: readonly string[] = ["host.coupon_percent", "host.audit"];

/** The host side of interfaces/host.mr. A real host would look coupons up in its database. */
class Host implements bindings.HostHost {
  couponPercent(code: string): bigint | undefined {
    return code === "SPRING20" ? 20n : undefined;
  }

  audit(message: string): null {
    console.log(`audit: ${message}`);
    return null;
  }
}

/** The order this demo prices, encoded by the typed bindings: two mugs, Gold, with a coupon. */
function sampleArgs(): MorrowValue[] {
  return [
    bindings.encodeOrder({
      id: "O-1001",
      tier: "Gold",
      country: "DE",
      lines: [{ sku: "MUG-01", quantity: 2n, unitCents: 1250n }],
      coupon: "SPRING20",
    }),
  ];
}

/** Decode the quote with the typed bindings. */
function describe(done: Done): string {
  const quote = bindings.decodePriceReturn(done);
  return `total ${quote.total} cents (subtotal ${quote.subtotal}, discount ${quote.discount}, shipping ${quote.shipping})`;
}
