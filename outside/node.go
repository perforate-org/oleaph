package main

import (
	"fmt"
	"io"
	"os"
	"os/exec"
	"regexp"
	"slices"
	"strings"
	"sync"
	"syscall"
	"time"
)

// Node is one `oleaph run` process, at an address of its own so that the
// network between two nodes can be cut by address.
type Node struct {
	ID     int
	host   string
	key    string
	disk   *Disk
	log    *os.File
	mutex  sync.Mutex
	live   *exec.Cmd
	stdin  io.WriteCloser
	paused bool
}

// Redis is where the node answers Redis clients.
func (n *Node) Redis() string { return n.host + ":6379" }

// public is where the others are told it listens.
func (n *Node) public() string { return n.host + ":" + outer }

func (n *Node) peer() string { return fmt.Sprintf("%d=%s,%s", n.ID, n.public(), n.key) }

// Kill stops the process as `kill -9` does: it gets to finish nothing.
func (n *Node) Kill() {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	if n.live == nil {
		return
	}
	_ = n.live.Process.Kill()
	_ = n.live.Wait()
	n.live, n.paused = nil, false
}

// LosePower kills the process and takes back what its disk was never told
// to keep.
func (n *Node) LosePower() error {
	n.Kill()
	return n.disk.LosePower()
}

// Pause stops the process where it is, until Resume: it comes back sure of
// everything it knew before.
func (n *Node) Pause() { n.signal(syscall.SIGSTOP, true) }

// Resume lets a paused process go on.
func (n *Node) Resume() { n.signal(syscall.SIGCONT, false) }

func (n *Node) signal(signal syscall.Signal, paused bool) {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	if n.live != nil && n.paused != paused {
		_ = n.live.Process.Signal(signal)
		n.paused = paused
	}
}

// Died says whether the process ended by itself: a crash, not a fault of
// ours.
func (n *Node) Died() bool {
	n.mutex.Lock()
	defer n.mutex.Unlock()
	if n.live == nil {
		return false
	}
	var status syscall.WaitStatus
	pid, err := syscall.Wait4(n.live.Process.Pid, &status, syscall.WNOHANG, nil)
	return err == nil && pid == n.live.Process.Pid
}

// Ask writes a line to the console of the node, and waits for an answer
// that begins with prefix: so many lines of it, within 40 seconds.
func (n *Node) Ask(line, prefix string, lines int) (string, error) {
	before, err := os.ReadFile(n.log.Name())
	if err != nil {
		return "", err
	}
	if _, err := io.WriteString(n.stdin, line+"\n"); err != nil {
		return "", err
	}
	var text []byte
	for range 400 {
		time.Sleep(100 * time.Millisecond)
		if text, err = os.ReadFile(n.log.Name()); err != nil {
			return "", err
		}
		answer := strings.SplitAfter(string(text[len(before):]), "\n")
		at := slices.IndexFunc(answer, func(s string) bool { return strings.HasPrefix(s, prefix) })
		if at >= 0 && len(answer) > at+lines {
			return strings.Join(answer[at:at+lines], ""), nil
		}
	}
	return "", fmt.Errorf("node %d does not answer %q with %q: %s", n.ID, line, prefix, text[len(before):])
}

// shard is a line of the console's status: the shard, and how the node's
// replica of it stands.
var shard = regexp.MustCompile(`(?m)^(s\d+)\b(.*)$`)

// Standing is how the node's replica of each shard stands, as its console's
// status tells.
func (n *Node) Standing() (map[string]string, error) {
	before, err := os.ReadFile(n.log.Name())
	if err != nil {
		return nil, err
	}
	// The help comes after the whole status.
	if _, err := n.Ask("status\nhelp", "commands:", 1); err != nil {
		return nil, err
	}
	text, err := os.ReadFile(n.log.Name())
	if err != nil {
		return nil, err
	}
	standing := map[string]string{}
	for _, line := range shard.FindAllStringSubmatch(string(text[len(before):]), -1) {
		standing[line[1]] = line[2]
	}
	return standing, nil
}
