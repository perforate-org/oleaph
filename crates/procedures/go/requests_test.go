package oleaph

import (
	"strings"
	"testing"
	"time"

	"github.com/perforate-org/oleaph-go/internal/calls"
)

func TestLimitsAreSaidAsTheDatabaseReadsThem(t *testing.T) {
	LimitRequests("/", EachAddress, 600, time.Minute)
	LimitRequests("POST /login", EachAddress, 10, time.Minute)
	LimitRequests("GET /posts/{id}/{$}", EachCaller, 5, time.Second)
	LimitFuel("/files/{path...}", EachAddress, 20e9, 24*time.Hour)
	want := "600 60000 address /*\n10 60000 address POST /login\n5 1000 caller GET /posts/:id/\n20000000000fuel 86400000 address /files/*"
	cards := calls.Cards()
	if at := cards[len(cards)-1]; at.Name != "oleaph:limits" || at.Description != want {
		t.Errorf("%+v", at)
	}
	for _, wrong := range []func(){
		func() { LimitRequests("login", EachAddress, 1, time.Minute) },
		func() { LimitRequests("/a*", EachAddress, 1, time.Minute) },
		func() { LimitRequests("/", EachAddress, 0, time.Minute) },
		func() { LimitRequests("/", EachAddress, 1, 25*time.Hour) },
	} {
		func() {
			defer func() {
				if said, _ := recover().(string); !strings.HasPrefix(said, "oleaph: the limit of") {
					t.Error("it is a limit")
				}
			}()
			wrong()
		}()
	}
}
