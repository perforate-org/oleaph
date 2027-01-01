package oleaph

import "github.com/perforate-org/oleaph-go/internal/host"

// Refused is what a read or a write panics with when the database refuses it. Unless the handler
// recovers it, the call answers 500 and none of its writes apply.
type Refused = host.Refused
