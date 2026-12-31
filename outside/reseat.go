package main

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"
)

// reseat has every committee in which the node lost its vote go on under new
// keys, as its operators would, and waits until the node votes again in each.
func (c *Cluster) reseat(n *Node, limit time.Duration) error {
	for _, one := range committees {
		for deadline := time.Now().Add(limit); ; time.Sleep(500 * time.Millisecond) {
			votes, err := n.votes(one)
			if err == nil && votes {
				break
			}
			if err == nil {
				err = c.renew(one, n)
			}
			if time.Now().After(deadline) {
				return errors.Join(err, fmt.Errorf("n%d has no vote in %s after %v", n.ID, one.name, limit))
			}
		}
	}
	return nil
}

// votes says whether the node votes in the committee, as its console tells.
func (n *Node) votes(one committee) (bool, error) {
	told, err := n.Ask("committees", fmt.Sprintf("s%d ", one.shard), 1)
	return err == nil && !strings.Contains(told, "without a vote"), err
}

// renew hands the shard of the committee on to the same members: the others
// under the keys they post, and n under the one it draws for the next
// committee that takes it in.
func (c *Cluster) renew(one committee, n *Node) error {
	others := slices.DeleteFunc(slices.Clone(c.Nodes), func(o *Node) bool { return o == n })
	key, err := c.keyOf(n.disk.Dir, "--vote", "standby")
	if err != nil {
		return err
	}
	// The first has them post their keys, and the second shows those.
	for range 2 {
		if _, err = others[0].Ask(fmt.Sprintf("renew %d", one.shard), fmt.Sprintf("shard %d", one.shard), 2); err != nil {
			return err
		}
		time.Sleep(time.Second)
	}
	draft, err := others[0].Ask(fmt.Sprintf("renew %d", one.shard), fmt.Sprintf("shard %d", one.shard), 2+len(c.Nodes))
	if err != nil {
		return err
	}
	lines := strings.Split(strings.TrimSpace(draft), "\n")
	for i, line := range lines {
		fields := strings.Fields(line)
		if len(fields) != 6 || fields[0] != "member" {
			continue
		}
		if fields[1] == fmt.Sprint(n.ID) {
			fields[4] = key
		}
		fields[5] = "operator" + fields[1]
		lines[i] = strings.Join(fields, " ")
	}
	text := strings.Join(lines, "\n") + "\n"
	file := filepath.Join(c.Dir, one.name+".proposal")
	if err := os.WriteFile(file, []byte(text), 0o644); err != nil {
		return err
	}
	for _, o := range others {
		endorsement, err := o.Ask("endorse "+file, "endorsement ", 1)
		if err != nil {
			return err
		}
		text += endorsement
	}
	if err := os.WriteFile(file, []byte(text), 0o644); err != nil {
		return err
	}
	_, err = others[0].Ask("change "+file, "ok: ", 1)
	return err
}
