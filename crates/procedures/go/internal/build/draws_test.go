package build

import (
	"io"
	"strings"
	"testing"
)

func TestThePackageOfAFunction(t *testing.T) {
	for function, want := range map[string]string{
		"main.main":                               "main",
		"crypto/rand.Read":                        "crypto/rand",
		"github.com/a/b.(*T).Do.func1":            "github.com/a/b",
		"github.com/a/b.Do[go.shape.struct{a/b}]": "github.com/a/b",
		"gopkg.in/yaml%2ev3.Unmarshal":            "gopkg.in/yaml.v3",
	} {
		if got := packageOf(function); got != want {
			t.Errorf("%s is of %s", function, got)
		}
	}
}

func TestTheAppMayNotDrawAndOthersAreTold(t *testing.T) {
	said := &saying{draws: drawing{
		module:   "example.org/app",
		standard: func(pkg string) bool { return !strings.Contains(pkg, ".") },
	}}
	say := func(line string) {
		if _, err := io.WriteString(said, line); err != nil {
			t.Fatal(err)
		}
	}
	say(drawn + "crypto/rand.Read github.com/quic-go/quic-go.init.0")
	if said.told != nil {
		t.Error("told before the line ends")
	}
	say(" main.main\n")
	if !said.told["github.com/quic-go/quic-go"] || said.own != "" || said.any {
		t.Error(said)
	}
	say(drawn + "crypto/rand.Read example.org/application.init main.main\n")
	if said.own != "" {
		t.Error("another module is taken for the app's")
	}
	say(drawn + "crypto/rand.Read example.org/app/keys.New main.main\n")
	if said.own != "example.org/app/keys" || said.any {
		t.Error(said.own)
	}
	say("hello\n")
	if !said.any {
		t.Error("what the app says is not noted")
	}
}
