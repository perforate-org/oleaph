package main

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"
)

// Assurance is which faults the namespaces of a cluster stand.
type Assurance string

const (
	// Crash has three nodes keep the default namespace, one of which may
	// fail.
	Crash Assurance = "cft"
	// Byzantine has four nodes keep two namespaces, each on a shard of its
	// own: one of the four may lie.
	Byzantine Assurance = "bft"
)

const (
	ledger = "ledger"
	audit  = "audit"
)

// committee is the shard that keeps a namespace of a Byzantine cluster.
type committee struct {
	name             string
	namespace, shard int
}

var committees = []committee{{ledger, 7, 40}, {audit, 8, 41}}

// MarshalText writes its name.
func (a Assurance) MarshalText() ([]byte, error) { return []byte(a), nil }

// UnmarshalText reads a name.
func (a *Assurance) UnmarshalText(text []byte) error {
	switch named := Assurance(text); named {
	case Crash, Byzantine:
		*a = named
		return nil
	default:
		return fmt.Errorf("no assurance is called %q", text)
	}
}

func (a Assurance) size() int {
	if a == Byzantine {
		return 4
	}
	return 3
}

// patience is how long a client waits for an answer: a committee may need
// a few seconds more to go on without a member.
func (a Assurance) patience() time.Duration {
	if a == Byzantine {
		return 10 * time.Second
	}
	return 3 * time.Second
}

// home is where a key of `oleaph client` is, as its command line says: half
// of the keys in each namespace of a Byzantine cluster, so that most
// transactions span both committees.
func (a Assurance) home(key string) []string {
	if a == Crash {
		return nil
	}
	return []string{"in", committees[int(key[1])%len(committees)].name}
}

func (c *Cluster) charter(namespace string) string { return filepath.Join(c.Dir, namespace+".charter") }

// charters writes the files that name the committees: every node in both,
// under a key of its own to vote with in each.
func (c *Cluster) charters() error {
	for _, one := range committees {
		text := fmt.Sprintf("shard %d\nnamespace %d %s\n", one.shard, one.namespace, one.name)
		for _, n := range c.Nodes {
			vote, err := c.keyOf(n.disk.Dir, "--vote", fmt.Sprint(one.shard))
			if err != nil {
				return err
			}
			text += fmt.Sprintf("member %d %s %s %s operator%d\n", n.ID, n.public(), n.key, vote, n.ID)
		}
		if err := os.WriteFile(c.charter(one.name), []byte(text), 0o644); err != nil {
			return err
		}
	}
	return nil
}

// estranged shows that committees which believe no proof of each other lock
// no key for a transaction across both, whichever of them would decide it:
// they could never be shown how it ended.
func (c *Cluster) estranged() error {
	const key, value = "stranger", "danger"
	for _, order := range [][2]string{{ledger, audit}, {audit, ledger}} {
		both := []string{"put", key, value, "in", order[0], "put", key, value, "in", order[1]}
		if out, err := c.Transact(0, both, 10*time.Second); err == nil || !strings.Contains(out, "believes no proof") {
			return fmt.Errorf("strangers are not told apart: %v: %s", err, lastLine(out))
		}
		for _, namespace := range order {
			out, err := c.Transact(0, []string{"put", key, value, "in", namespace}, 10*time.Second)
			if last := lastLine(out); err != nil || !strings.HasPrefix(last, "committed at") {
				return fmt.Errorf("a key of %s stays locked: %v: %s", namespace, err, last)
			}
		}
	}
	return nil
}

// acquaint has each committee believe the proofs of the other, without
// which no transaction spans both.
func (c *Cluster) acquaint() error {
	first, last := committees[0], committees[1]
	return errors.Join(c.introduce(first, last), c.introduce(last, first))
}

// introduce has the committee one believe the proofs of other: its members
// sign the words of the other, and one of them hands them in.
func (c *Cluster) introduce(one, other committee) error {
	first := c.Nodes[0]
	told, err := first.Ask("vouchers", fmt.Sprintf("peer %d %d ", other.shard, other.namespace), len(c.Nodes)+1)
	if err != nil {
		return err
	}
	file := filepath.Join(c.Dir, one.name+".amendment")
	text := fmt.Sprintf("shard %d\nserial 0\n%s", one.shard, told)
	if err := os.WriteFile(file, []byte(text), 0o644); err != nil {
		return err
	}
	for _, n := range c.Nodes[:len(c.Nodes)-1] {
		endorsement, err := n.Ask("consent "+file, "endorsement ", 1)
		if err != nil {
			return err
		}
		text += endorsement
	}
	if err := os.WriteFile(file, []byte(text), 0o644); err != nil {
		return err
	}
	_, err = first.Ask("amend "+file, fmt.Sprintf("ok: s%d is on terms 1", one.shard), 1)
	return err
}
