package oleaph

import (
	"net/http"
	"runtime/debug"
	"unsafe"

	"go.bytecodealliance.org/wasi/wasihttp"

	_ "github.com/perforate-org/oleaph-go/internal/base"
	"github.com/perforate-org/oleaph-go/internal/calls"
	_ "github.com/perforate-org/oleaph-go/internal/db/exports/wit_exports" // the app's procedures
	"github.com/perforate-org/oleaph-go/internal/fetch"
	"github.com/perforate-org/oleaph-go/internal/host"
)

var served http.Handler

// Serve has handler answer the app's requests. Call it last in main.
//
// In a program that "go run" runs, it answers at localhost, on the port that the variable PORT says
// or 3000, one request at a time, from a database in memory. It returns only in an app that is built.
func Serve(handler http.Handler) { served = handler }

// mostMemory is how much a call may hold before it looks for what it no longer uses: most end first.
const mostMemory = 64 << 20

func init() {
	debug.SetGCPercent(-1)
	debug.SetMemoryLimit(mostMemory)
	sendBy(fetch.Send)
	wasihttp.HandleFunc(func(w http.ResponseWriter, r *http.Request) {
		host.Begin()
		calls.Of(served, r).To(w)
	})
}

//go:linkname appMain main.main
func appMain()

// oleaphInit runs main as the app is built.
//
//go:wasmexport oleaph_init
func oleaphInit() {
	host.Keep()
	appMain()
	if served == nil {
		panic("oleaph: main ended without a call of oleaph.Serve")
	}
	planJSON()
}

// sendBy has every http.Client send its requests so.
//
//go:linkname sendBy net/http.oleaphSendBy
func sendBy(send func(*http.Request) (*http.Response, error))

//go:linkname planJSON encoding/json/v2.oleaphPlan
func planJSON()

//go:linkname sbrk runtime.sbrk
func sbrk(n uintptr) unsafe.Pointer

// adapterRoom is the memory that the adapter from WASI preview 1 to 2 takes in each call: 192 KiB, as
// the build knows too.
var adapterRoom = sbrk(192 << 10)

// oleaphRoom tells the build where that is.
//
//go:wasmexport oleaph_room
func oleaphRoom() uint32 { return uint32(uintptr(adapterRoom)) }
