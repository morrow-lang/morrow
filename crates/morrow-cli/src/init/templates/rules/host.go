// export is the export this host calls.
const export = "price"

// capabilityCeiling lists the host functions the rules may reach. A candidate whose `price`
// can reach anything else is rejected before it loads.
var capabilityCeiling = []string{"host.coupon_percent", "host.audit"}

// host is the host side of interfaces/host.mr. A real host would look coupons up in its
// database.
type host struct{}

func (host) CouponPercent(code string) (*int64, error) {
	if code != "SPRING20" {
		return nil, nil
	}
	percent := int64(20)
	return &percent, nil
}

func (host) Audit(message string) error {
	fmt.Println("audit:", message)
	return nil
}

// dispatch prices two mugs for a Gold customer with a coupon through the typed bindings.
func dispatch(vm *morrow.VM, instance *morrow.Instance) (string, error) {
	coupon := "SPRING20"
	order := bindings.Order{
		Id:      "O-1001",
		Tier:    bindings.TierGold,
		Country: "DE",
		Lines:   []bindings.Line{{Sku: "MUG-01", Quantity: 2, UnitCents: 1250}},
		Coupon:  &coupon,
	}
	quote, _, err := bindings.Price(vm, instance, &limits, order)
	if err != nil {
		return "", err
	}
	return fmt.Sprintf("total %d cents (subtotal %d, discount %d, shipping %d)",
		quote.Total, quote.Subtotal, quote.Discount, quote.Shipping), nil
}
