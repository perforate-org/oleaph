package oleaph

import "github.com/perforate-org/oleaph-go/internal/host"

// Principal is who signs calls: a person with a key or a passkey, or a daemon. It is in the text form
// that the Internet Computer gives a principal, as "2vxsx-fae", so it can be a key of a map, and a value.
type Principal = host.Principal

// ParsePrincipal checks that text is the text form of a principal.
func ParsePrincipal(text string) (Principal, error) { return host.ParsePrincipal(text) }

// Caller is who signed the call, and whether anyone did: the same on every replica.
func Caller() (who Principal, ok bool) {
	caller := host.DB.Caller()
	return caller.Principal, caller.Kind == host.Person
}

// CallerDaemon is the name of the daemon of the space whose program made the call, and whether one did.
func CallerDaemon() (name string, ok bool) {
	caller := host.DB.Caller()
	return caller.Daemon, caller.Kind == host.Program
}
