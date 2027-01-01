package main

import (
	"bytes"
	"errors"
	"fmt"
	"math/rand"
	"os"
	"os/exec"
	"path/filepath"
)

// Medium is what a node keeps its files on.
type Medium int

const (
	// Plain is a directory. The system keeps what a killed process wrote,
	// synced or not, so a power loss cannot be told from a kill.
	Plain Medium = iota
	// Image is a file system of the node's own in a file, which can be
	// taken back to what had reached it. It needs root.
	Image
)

// Disk is the directory of one node.
type Disk struct {
	Dir    string
	medium Medium
	image  string
}

func run(name string, args ...string) error {
	if out, err := exec.Command(name, args...).CombinedOutput(); err != nil {
		return fmt.Errorf("%s %v: %w: %s", name, args, err, out)
	}
	return nil
}

// NewDisk makes an empty disk at dir.
func NewDisk(dir string, medium Medium) (*Disk, error) {
	d := &Disk{Dir: dir, medium: medium, image: dir + ".img"}
	if err := os.MkdirAll(dir, 0o755); err != nil || medium == Plain {
		return d, err
	}
	if err := run("truncate", "-s", "4G", d.image); err != nil {
		return nil, err
	}
	if err := run("mkfs.ext4", "-q", "-F", d.image); err != nil {
		return nil, err
	}
	return d, d.mount()
}

// The file system writes back what nobody synced only every five minutes,
// so that a power loss has something to lose.
func (d *Disk) mount() error {
	return run("mount", "-o", "loop,commit=300", d.image, d.Dir)
}

// LosePower puts the disk back to what the file system had handed to the
// device. What a process wrote and did not sync is still in the system's
// memory, not in the image, so a copy of the image is what a machine finds
// when its power comes back.
func (d *Disk) LosePower() error {
	if d.medium == Plain {
		return nil
	}
	found := d.image + ".found"
	if err := run("cp", "--sparse=always", d.image, found); err != nil {
		return err
	}
	if err := run("umount", d.Dir); err != nil {
		return err
	}
	if err := os.Rename(found, d.image); err != nil {
		return err
	}
	return d.mount()
}

// fill puts the files of dir, and only those, on the disk.
func (d *Disk) fill(dir string) error {
	entries, err := os.ReadDir(d.Dir)
	if err != nil {
		return err
	}
	for _, entry := range entries {
		err = errors.Join(err, os.RemoveAll(filepath.Join(d.Dir, entry.Name())))
	}
	return errors.Join(err, run("cp", "-a", dir+"/.", d.Dir))
}

// Wipe removes all but the node's secret.
func (d *Disk) Wipe() error {
	entries, err := os.ReadDir(d.Dir)
	for _, entry := range entries {
		if entry.Name() != "node.secret" {
			err = errors.Join(err, os.RemoveAll(filepath.Join(d.Dir, entry.Name())))
		}
	}
	return err
}

// Rot changes one bit of the last file of each shard's log.
func (d *Disk) Rot(r *rand.Rand) error {
	logs, err := filepath.Glob(filepath.Join(d.Dir, "shards", "*", "log"))
	blocks, none := filepath.Glob(filepath.Join(d.Dir, "bft", "*", "blocks"))
	logs, err = append(logs, blocks...), errors.Join(err, none)
	for _, log := range logs {
		files, unread := filepath.Glob(filepath.Join(log, "*.wal"))
		err = errors.Join(err, unread)
		if len(files) > 0 {
			err = errors.Join(err, rot1(files[len(files)-1], r))
		}
	}
	return err
}

// rot1 changes one bit of what the file at path holds before the zeros it
// ends with, if it holds anything.
func rot1(path string, r *rand.Rand) error {
	held, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	end := len(bytes.TrimRight(held, "\x00"))
	if end == 0 {
		return nil
	}
	held[r.Intn(end)] ^= 1 << r.Intn(8)
	return os.WriteFile(path, held, 0o600)
}

// Close unmounts the disk.
func (d *Disk) Close() {
	if d.medium == Image {
		_ = run("umount", d.Dir)
	}
}
