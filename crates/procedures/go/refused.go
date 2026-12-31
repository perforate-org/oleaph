package oleaph

// Refused is what a read or a write panics with when the database refuses it. Unless the handler
// recovers it, the call answers 500 and none of its writes apply.
type Refused struct{ why string }

// Error says why.
func (r *Refused) Error() string { return "oleaph: " + r.why }

// The reasons that both databases give, the one of a shard and the one in memory.
const (
	readOnly     = "the call only reads: write in a POST, PUT, PATCH or DELETE"
	notAnInteger = "the key holds no integer"
	overflow     = "the sum does not fit in 64 bits"
)

func refuse(why string) { panic(&Refused{why}) }
