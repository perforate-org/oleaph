package main

import (
	"os"
	"path/filepath"
	"testing"
)

// A power loss that loses nothing would find nothing.
func TestAPowerLossTakesWhatWasNotSynced(t *testing.T) {
	if os.Geteuid() != 0 {
		t.Skip("mounting takes root")
	}
	disk, err := NewDisk(filepath.Join(t.TempDir(), "disk"), Image)
	if err != nil {
		t.Fatal(err)
	}
	defer disk.Close()
	file, err := os.Create(filepath.Join(disk.Dir, "file"))
	if err != nil {
		t.Fatal(err)
	}
	write := func(text string) {
		if _, err := file.WriteString(text); err != nil {
			t.Fatal(err)
		}
	}
	write("kept")
	if err := file.Sync(); err != nil {
		t.Fatal(err)
	}
	folder, err := os.Open(disk.Dir)
	if err != nil {
		t.Fatal(err)
	}
	if err := folder.Sync(); err != nil {
		t.Fatal(err)
	}
	folder.Close()
	write(", and lost")
	file.Close()
	if err := disk.LosePower(); err != nil {
		t.Fatal(err)
	}
	found, err := os.ReadFile(filepath.Join(disk.Dir, "file"))
	if err != nil || string(found) != "kept" {
		t.Errorf("found %q, %v", found, err)
	}
}
