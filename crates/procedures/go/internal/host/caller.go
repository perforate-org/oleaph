package host

import (
	"encoding/base32"
	"encoding/binary"
	"errors"
	"hash/crc32"
	"strings"
)

// Caller is who a call is from.
type Caller struct {
	Kind CallerKind
	// Principal is who signed it, if Kind is [Person].
	Principal Principal
	// Daemon is the name of the daemon whose program made it, if Kind is [Program].
	Daemon string
}

// CallerKind is what is known of a caller.
type CallerKind int

// No one proved who they are; someone signed the call; it is of a daemon's program; or of the shard,
// which fires timers and brings messages and what errands came to.
const (
	Nobody CallerKind = iota
	Person
	Program
	Shard
)

// Principal is who signs calls: a person with a key or a passkey, or a daemon. It is in the text form
// that the Internet Computer gives a principal, as "2vxsx-fae", so it can be a key of a map, and a value.
type Principal string

// mostPrincipal is the most bytes of a principal.
const mostPrincipal = 29

// group is how many letters of the text form stand together.
const group = 5

var principalText = base32.NewEncoding("abcdefghijklmnopqrstuvwxyz234567").WithPadding(base32.NoPadding)

var errPrincipal = errors.New("oleaph: not the text form of a principal")

// PrincipalOf is the principal of those bytes.
func PrincipalOf(raw []byte) Principal {
	checked := append(binary.BigEndian.AppendUint32(nil, crc32.ChecksumIEEE(raw)), raw...)
	text := principalText.EncodeToString(checked)
	var said strings.Builder
	for ; len(text) > group; text = text[group:] {
		said.WriteString(text[:group] + "-")
	}
	return Principal(said.String() + text)
}

// ParsePrincipal checks that text is the text form of a principal.
func ParsePrincipal(text string) (Principal, error) {
	checked, err := principalText.DecodeString(strings.ReplaceAll(text, "-", ""))
	if err != nil || len(checked) < crc32.Size || len(checked) > crc32.Size+mostPrincipal {
		return "", errPrincipal
	}
	if PrincipalOf(checked[crc32.Size:]) != Principal(text) {
		return "", errPrincipal
	}
	return Principal(text), nil
}

// Bytes is its bytes, 29 at most, or none if it is not the text form of a principal.
func (p Principal) Bytes() []byte {
	if _, err := ParsePrincipal(string(p)); err != nil {
		return nil
	}
	checked, _ := principalText.DecodeString(strings.ReplaceAll(string(p), "-", ""))
	return checked[crc32.Size:]
}
