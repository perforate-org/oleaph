package oleaph

import (
	"fmt"
	"strconv"
	"strings"
	"time"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
)

// Counted is whom [LimitRequests] and [LimitFuel] count for, each by itself.
type Counted string

const (
	// EachAddress is an address, or a network of IPv6 (/64), that requests come from.
	EachAddress Counted = "address"
	// EachCaller is whoever signed a request, or its address where nobody did. Whoever wants to can make
	// a new key for each request, so set a limit for addresses too.
	EachCaller Counted = "caller"
)

// limits is the lines of the card that says them: `oleaph-rates` reads it.
var limits []string

// LimitRequests lets each ask for what times at once, and as many in each period after that. Whoever asks
// for more is answered 429, and the app does not run for it. Call it in main.
//
//	oleaph.LimitRequests("/", oleaph.EachAddress, 600, time.Minute)
//	oleaph.LimitRequests("POST /login", oleaph.EachAddress, 10, time.Minute)
//
// What is a pattern as [net/http.ServeMux] has it, without a host: "/posts/{id}", or "/api/" for all that
// follows. A period is at most a day.
//
// Each node counts by itself, in memory, what comes to it. So this keeps those who hammer an app from
// costing it much. For what must hold to the last count, there is [Limit].
func LimitRequests(what string, each Counted, times int, per time.Duration) {
	limitAsked(what, each, strconv.Itoa(times), int64(times), per)
}

// LimitFuel lets each ask for what while the answers burned less than so much fuel, which comes back
// little by little, all of it in the period:
//
//	oleaph.LimitFuel("/", oleaph.EachAddress, 20e9, 24*time.Hour)
//
// What an answer burned is known once it is there. So the last ones may burn more, which is then waited
// for.
func LimitFuel(what string, each Counted, fuel int64, per time.Duration) {
	limitAsked(what, each, strconv.FormatInt(fuel, 10)+"fuel", fuel, per)
}

func limitAsked(what string, each Counted, most string, some int64, per time.Duration) {
	path, err := pathOf(what)
	if err == nil && (some < 1 || per < time.Millisecond || per > 24*time.Hour) {
		err = fmt.Errorf("%s in %v is no limit", most, per)
	}
	if err != nil {
		panic(fmt.Sprintf("oleaph: the limit of %q: %v", what, err))
	}
	if len(limits) == 0 {
		calls.DescribeLast(func() calls.Card {
			return calls.Card{Name: "oleaph:limits", Description: strings.Join(limits, "\n"), Access: host.Writes}
		})
	}
	limits = append(limits, fmt.Sprintf("%s %d %s %s", most, per.Milliseconds(), each, path))
}

// pathOf is the pattern of a [net/http.ServeMux] as a limit has it: ":id" for "{id}", and a last "*" for
// all that follows.
func pathOf(pattern string) (string, error) {
	method, path, methodic := strings.Cut(pattern, " ")
	if !methodic {
		method, path = "", pattern
	}
	if !strings.HasPrefix(path, "/") {
		return "", fmt.Errorf("a path begins with /")
	}
	parts := strings.Split(path[1:], "/")
	for i, part := range parts {
		last := i == len(parts)-1
		name, wild := strings.CutPrefix(part, "{")
		name, closed := strings.CutSuffix(name, "}")
		switch {
		case last && (part == "" || wild && closed && strings.HasSuffix(name, "...")):
			parts[i] = "*"
		case last && part == "{$}":
			parts[i] = ""
		case wild && closed:
			parts[i] = ":" + name
		case strings.ContainsAny(part, "{}*:?# \\"):
			return "", fmt.Errorf("%q is no part of a path", part)
		}
	}
	said := "/" + strings.Join(parts, "/")
	if methodic {
		said = method + " " + said
	}
	return said, nil
}
