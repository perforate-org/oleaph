package main

import (
	"fmt"
	"io"
	"os"
	"os/exec"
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

func (n *Node) peer() string { return fmt.Sprintf("%d=%s:7000,%s", n.ID, n.host, n.key) }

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

// write has the node take one write.
func (n *Node) write() error {
	conn, err := Dial(n.Redis(), 2*time.Second)
	if err != nil {
		return err
	}
	defer conn.Close()
	_, err = conn.Do("SET", "awake", fmt.Sprint(n.ID))
	return err
}
