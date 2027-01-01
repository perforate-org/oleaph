package query

import (
	"encoding/hex"
	"errors"
	"fmt"
	"math/big"
	"strconv"
	"strings"
	"time"
)

// Decimal is an exact decimal number of up to 38 digits, as "12.50".
type Decimal string

// digits is the most of a decimal, in all and after the point.
const digits = 38

var ten = big.NewInt(10)

// units is what the decimal is ten to the power of scale parts of, without zeros at the end.
func (d Decimal) units() (units *big.Int, scale int, err error) {
	whole, part, pointed := strings.Cut(string(d), ".")
	unsigned := strings.TrimPrefix(whole, "-")
	if unsigned == "" || pointed && part == "" || strings.Trim(unsigned+part, "0123456789") != "" {
		return nil, 0, fmt.Errorf("%q is no decimal, as 12.50", string(d))
	}
	part = strings.TrimRight(part, "0")
	units, _ = new(big.Int).SetString(whole+part, 10)
	if len(part) > digits || len(strings.TrimLeft(unsigned+part, "0")) > digits {
		return nil, 0, fmt.Errorf("%s has more than the %d digits of a decimal", d, digits)
	}
	return units, len(part), nil
}

// decimalOf writes the decimal, with at least so many digits after the point.
func decimalOf(units *big.Int, scale, shown int) Decimal {
	if shown > scale {
		units = new(big.Int).Mul(units, new(big.Int).Exp(ten, big.NewInt(int64(shown-scale)), nil))
		scale = shown
	}
	if scale == 0 {
		return Decimal(units.String())
	}
	said := new(big.Int).Abs(units).String()
	if len(said) <= scale {
		said = strings.Repeat("0", scale+1-len(said)) + said
	}
	said = said[:len(said)-scale] + "." + said[len(said)-scale:]
	if units.Sign() < 0 {
		said = "-" + said
	}
	return Decimal(said)
}

// UUID is a universally unique identifier.
type UUID [16]byte

var errUUID = errors.New("oleaph: not a UUID, as a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")

// ParseUUID is the UUID that text writes: 32 hexadecimal digits in groups of 8, 4, 4, 4 and 12.
func ParseUUID(text string) (UUID, error) {
	var u UUID
	if len(text) != 36 || text[8] != '-' || text[13] != '-' || text[18] != '-' || text[23] != '-' {
		return u, errUUID
	}
	raw, err := hex.DecodeString(strings.ReplaceAll(text, "-", ""))
	if err != nil || len(raw) != len(u) {
		return u, errUUID
	}
	return UUID(raw), nil
}

func (u UUID) String() string {
	said := hex.EncodeToString(u[:])
	return said[:8] + "-" + said[8:12] + "-" + said[12:16] + "-" + said[16:20] + "-" + said[20:]
}

// MarshalText writes it as [UUID.String] does.
func (u UUID) MarshalText() ([]byte, error) { return []byte(u.String()), nil }

// UnmarshalText reads what [UUID.MarshalText] writes.
func (u *UUID) UnmarshalText(text []byte) error {
	read, err := ParseUUID(string(text))
	if err == nil {
		*u = read
	}
	return err
}

// Date is a day, wherever it is.
type Date struct {
	Year  int
	Month time.Month
	Day   int
}

const secondsOfDay = 24 * 60 * 60

// DateOf is the day that t is on where it is.
func DateOf(t time.Time) Date {
	year, month, day := t.Date()
	return Date{year, month, day}
}

// In is the moment that the day begins there.
func (d Date) In(where *time.Location) time.Time {
	return time.Date(d.Year, d.Month, d.Day, 0, 0, 0, 0, where)
}

func (d Date) String() string { return d.In(time.UTC).Format(time.DateOnly) }

// MarshalText writes it as [Date.String] does.
func (d Date) MarshalText() ([]byte, error) { return []byte(d.String()), nil }

// UnmarshalText reads what [Date.MarshalText] writes.
func (d *Date) UnmarshalText(text []byte) error {
	t, err := time.Parse(time.DateOnly, string(text))
	if err == nil {
		*d = DateOf(t)
	}
	return err
}

// days is how many days it is after 1970 began.
func (d Date) days() int64 { return d.In(time.UTC).Unix() / secondsOfDay }

func dayAfter(days int64) Date { return DateOf(time.Unix(days*secondsOfDay, 0).UTC()) }

// TimeOfDay is what a clock shows.
type TimeOfDay struct{ Hour, Minute, Second, Nanosecond int }

// TimeOfDayOf is what a clock shows at t where it is.
func TimeOfDayOf(t time.Time) TimeOfDay {
	hour, minute, second := t.Clock()
	return TimeOfDay{hour, minute, second, t.Nanosecond()}
}

func (c TimeOfDay) String() string {
	return time.Date(1970, 1, 1, c.Hour, c.Minute, c.Second, c.Nanosecond, time.UTC).Format("15:04:05.999999999")
}

// MarshalText writes it as [TimeOfDay.String] does.
func (c TimeOfDay) MarshalText() ([]byte, error) { return []byte(c.String()), nil }

// UnmarshalText reads what [TimeOfDay.MarshalText] writes.
func (c *TimeOfDay) UnmarshalText(text []byte) error {
	t, err := time.Parse(time.TimeOnly, string(text))
	if err == nil {
		*c = TimeOfDayOf(t)
	}
	return err
}

func (c TimeOfDay) nanos() int64 {
	return int64(c.Hour)*int64(time.Hour) + int64(c.Minute)*int64(time.Minute) + int64(c.Second)*int64(time.Second) + int64(c.Nanosecond)
}

func (c TimeOfDay) check() error {
	if c.Hour < 0 || c.Hour > 23 || c.Minute < 0 || c.Minute > 59 || c.Second < 0 || c.Second > 59 ||
		c.Nanosecond < 0 || c.Nanosecond >= int(time.Second) {
		return fmt.Errorf("no clock shows %+v", struct{ Hour, Minute, Second, Nanosecond int }(c))
	}
	return nil
}

func shownAt(nanos int64) TimeOfDay { return TimeOfDayOf(time.Unix(0, nanos).UTC()) }

// LocalDateTime is a day and what a clock shows, wherever it is.
type LocalDateTime struct {
	Date
	TimeOfDay
}

// LocalDateTimeOf is the day of t, and what a clock shows, where it is.
func LocalDateTimeOf(t time.Time) LocalDateTime { return LocalDateTime{DateOf(t), TimeOfDayOf(t)} }

// In is the moment that it is there.
func (l LocalDateTime) In(where *time.Location) time.Time {
	return time.Date(l.Year, l.Month, l.Day, l.Hour, l.Minute, l.Second, l.Nanosecond, where)
}

func (l LocalDateTime) String() string { return l.Date.String() + "T" + l.TimeOfDay.String() }

// MarshalText writes it as [LocalDateTime.String] does.
func (l LocalDateTime) MarshalText() ([]byte, error) { return []byte(l.String()), nil }

// UnmarshalText reads what [LocalDateTime.MarshalText] writes.
func (l *LocalDateTime) UnmarshalText(text []byte) error {
	t, err := time.Parse(time.DateOnly+"T"+time.TimeOnly, string(text))
	if err == nil {
		*l = LocalDateTimeOf(t)
	}
	return err
}

// ZonedTime is what a clock shows at an offset from UTC.
type ZonedTime struct {
	TimeOfDay
	// Offset is how many seconds the clock is ahead of UTC.
	Offset int
}

func (z ZonedTime) String() string {
	written := "Z07:00"
	if z.Offset%60 != 0 {
		written = "Z07:00:00"
	}
	return z.TimeOfDay.String() + time.Unix(0, 0).In(time.FixedZone("", z.Offset)).Format(written)
}

// MarshalText writes it as [ZonedTime.String] does.
func (z ZonedTime) MarshalText() ([]byte, error) { return []byte(z.String()), nil }

// UnmarshalText reads what [ZonedTime.MarshalText] writes.
func (z *ZonedTime) UnmarshalText(text []byte) error {
	t, err := time.Parse(time.TimeOnly+"Z07:00", string(text))
	if err != nil {
		t, err = time.Parse(time.TimeOnly+"Z07:00:00", string(text))
	}
	if err == nil {
		_, offset := t.Zone()
		*z = ZonedTime{TimeOfDayOf(t), offset}
	}
	return err
}

// ZonedDateTime is a moment with the offset from UTC that it is told at, as a parameter: a [time.Time]
// alone is only the moment.
type ZonedDateTime struct{ time.Time }

// Interval is a stretch of time that counts in months too, which are not all as long. A stretch without
// any is a [time.Duration].
type Interval struct {
	Months int32
	Time   time.Duration
}

func (i Interval) String() string { return strconv.Itoa(int(i.Months)) + " months " + i.Time.String() }

// JSON is a document that a query is given: Of is made one as encoding/json does.
type JSON struct{ Of any }

// NodeID is a node of the graph.
type NodeID uint64

// Node is a node of the graph, and what is known of it.
type Node struct {
	ID         NodeID         `json:"id"`
	Labels     []string       `json:"labels"`
	Properties map[string]any `json:"properties"`
}

// Edge is an edge of the graph, and what is known of it.
type Edge struct {
	Label      string         `json:"label"`
	From       NodeID         `json:"from"`
	To         NodeID         `json:"to"`
	Properties map[string]any `json:"properties"`
}

// Path is nodes in their order, and the edges between them.
type Path struct {
	Nodes []Node `json:"nodes"`
	Edges []Edge `json:"edges"`
}
