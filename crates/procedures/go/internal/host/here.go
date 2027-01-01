//go:build !wasip1

package host

// Here is the database of this process.
var Here = &Memory{}

// DB is the database that the call runs in.
var DB Database = Here
