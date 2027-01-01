package toolchain

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

// Go is the version of Go that apps are built with. The edits are to its files alone.
const Go = "go1.27.5"

// A source is a file of Go that is changed: found by its path in GOROOT/src, told by its hash.
type source struct {
	path, sum string
	edits     []edit
}

// An edit puts into in the place of from, which the file has once.
type edit struct{ from, into string }

// after is the edit that adds what follows from.
func after(from, add string) edit { return edit{from, from + add} }

// before is the edit that adds what comes ahead of from.
func before(add, from string) edit { return edit{from, add + from} }

// An added file is one of patches that Go has not, at path in GOROOT/src.
type added struct{ path, patch string }

func sumOf(text []byte) string {
	sum := sha256.Sum256(text)
	return hex.EncodeToString(sum[:])
}

// changed reads the file from root and changes it.
func (s source) changed(root string) (string, error) {
	was, err := os.ReadFile(filepath.Join(root, "src", s.path))
	if err != nil {
		return "", err
	}
	if sumOf(was) != s.sum {
		return "", fmt.Errorf("%s in %s is not the one of %s", s.path, root, Go)
	}
	text := string(was)
	for _, e := range s.edits {
		if n := strings.Count(text, e.from); n != 1 {
			return "", fmt.Errorf("%s has %q %d times", s.path, e.from, n)
		}
		text = strings.Replace(text, e.from, e.into, 1)
	}
	return text, nil
}

// The runtime of apps. Its randomness follows the call, a wait moves the clock on instead of waiting,
// reflection finds the types that the linker has put apart, and the build is told who draws from
// crypto/rand before there is a call.
var (
	runtimeSources = []source{
		{"runtime/os_wasip1.go", "c8ddc4ddc00af788539897f9a75c814d9c7fcfe9416dbf977f896631c158a3ca", []edit{
			{"	if random_get(&r[0], size(len(r))) != 0 {\n		return 0\n	}\n	return len(r)\n", "	return oleaphSeed(r)\n"},
			before("	time += timestamp(oleaphSlept)\n", "	return int64(time / 1000000000)"),
			{"	return int64(time)\n", "	return int64(time) + oleaphSlept\n"},
		}},
		{"runtime/netpoll_wasip1.go", "5462ad1c05a38ba052d77b3795fb284e2606471585ef5faef4f99cc27f400082", []edit{
			before("	if delay > 0 && len(subs) == 1 {\n		// Nothing else can happen: the wait is over at once.\n		oleaphSlept += delay\n		unlock(&mtx)\n		return gList{}, 0\n	}\n\n",
				"	// If delay >= 0, we include a subscription of type Clock"),
		}},
		{"runtime/runtime1.go", "3eee37fa8927b469e4f746598d79a6df3efc58f85e0ccd2ecddc88075ad75dd1", []edit{
			after("	var rest [][]*abi.Type\n", "	rest = append(rest, oleaphTypelinks(modules[0]))\n"),
		}},
		{"crypto/internal/sysrand/rand_wasip1.go", "9e956227290cd25d9b9b0f155aafdd3ef28cd061f2ea361c0a09517116ae51b6", []edit{
			before("	oleaphDraws()\n", "	return syscall.RandomGet(b)\n"),
		}},
		{"net/http/roundtrip.go", "a02501dcc615b6af4144655cd28f6a6901973267d2a188794e4552104dcf589a", []edit{
			before("	if oleaphSend != nil {\n		return oleaphSend(req)\n	}\n", "	return t.roundTrip(req)\n"),
		}},
		{"encoding/json/v2/arshal.go", "3f5255a2bcca3089b92decab8cf530ab83bb07645223505dee5b5f50539393e9", []edit{
			after("func Marshal(in any, opts ...Options) (out []byte, err error) {\n", "	if planned, ok := marshalPlanned(in, opts, endless); ok {\n		return planned, nil\n	}\n"),
			after("func Unmarshal(in []byte, out any, opts ...Options) (err error) {\n", "	if unmarshalPlanned(in, out, opts) {\n		return nil\n	}\n"),
			{"	enc := export.GetStreamingEncoder(out, opts...)\n	defer export.PutStreamingEncoder(enc)\n	xe := export.Encoder(enc)\n	xe.Flags.Set(jsonflags.OmitTopLevelNewline | 1)\n	err = marshalEncode(enc, in, &xe.Struct)\n", "	enc := export.GetStreamingEncoder(out, opts...)\n	defer export.PutStreamingEncoder(enc)\n	xe := export.Encoder(enc)\n	xe.Flags.Set(jsonflags.OmitTopLevelNewline | 1)\n	if planned, ok := marshalPlanned(in, opts, streamed); ok {\n		err = xe.WriteWhole(planned)\n	} else {\n		err = marshalEncode(enc, in, &xe.Struct)\n	}\n"},
			{"	dec := export.GetStreamingDecoder(in, opts...)\n	defer export.PutStreamingDecoder(dec)\n	xd := export.Decoder(dec)\n	err = unmarshalDecode(dec, out, &xd.Struct, true)\n", "	dec := export.GetStreamingDecoder(in, opts...)\n	defer export.PutStreamingDecoder(dec)\n	xd := export.Decoder(dec)\n	if !readPlanned(dec, out, opts) {\n		err = unmarshalDecode(dec, out, &xd.Struct, true)\n	}\n"},
		}},
		{"encoding/json/v2_stream.go", "ae20daf462b86bf14884637fc2e8256aaadd9bba91c580fbb6840020e6a12898", []edit{
			after("	\"reflect\"\n\n", "	\"encoding/json/internal\"\n"),
			before("	if internal.TakePlanned(dec.dec, v, dec.opts) {\n		dec.hadPeeked, dec.hadEOF = false, false\n		return nil\n	}\n", "	b, err := dec.dec.ReadValue()\n"),
			{"	e := export.GetBufferedEncoder(enc.opts)\n	defer export.PutBufferedEncoder(e)\n	if err := jsonv2.MarshalEncode(e, v); err != nil {\n		return err\n	}\n	b := export.Encoder(e).Buf // b must not leak current scope\n", "	b, err := jsonv2.Marshal(v, enc.opts)\n	if err != nil {\n		return err\n	}\n"},
		}},
	}
	runtimeAdded = []added{
		{"net/http/oleaph.go", "patches/http_oleaph.go.txt"},
		{"encoding/json/internal/oleaph.go", "patches/jsoninternal_oleaph.go.txt"},
		{"encoding/json/jsontext/oleaph.go", "patches/jsontext_oleaph.go.txt"},
		{"encoding/json/v2/oleaph.go", "patches/json_oleaph.go.txt"},
		{"encoding/json/v2/oleaph_wasip1.go", "patches/json_wasip1_oleaph.go.txt"},
		{"runtime/oleaph_wasip1.go", "patches/runtime_oleaph.go.txt"},
		{"crypto/internal/sysrand/oleaph_wasip1.go", "patches/sysrand_oleaph.go.txt"},
	}
)

// The linker of apps: patches/link_oleaph.go.txt says what it does.
var (
	linkerSources = []source{
		{"cmd/link/internal/ld/lib.go", "110a8e17890d6cb91864a6415060ce159e614e35e8bc2c50e53d3c746cc542fe", []edit{
			{"	// ctxt.Library grows during the loop, so not a range loop.\n	i := 0\n", "	i := oleaphLoad(ctxt)\n"},
		}},
		{"cmd/link/internal/ld/deadcode.go", "ee4b840495b63f9c994e84297a4a009c5588af40041833866db23a14201699e0", []edit{
			after("	d.init()\n", "	d.oleaphMark()\n"),
		}},
		{"cmd/link/internal/ld/data.go", "2f51cea9197f1fc3dc4ccb62738f807400817a9759b960c5fbcf4403d7f5f08d", []edit{
			{"		st := state.symType(s)\n\n		if st <= sym.STEXTEND", "		st := oleaphKind(s, state.symType(s))\n		oleaphLaid(s, st)\n\n		if st <= sym.STEXTEND"},
			{"	wg.Wait()\n\n	if ctxt.IsELF {\n		// Make .rela", "	wg.Wait()\n	state.oleaphOrder()\n\n	if ctxt.IsELF {\n		// Make .rela"},
			after("	case sym.STYPE:\n", "		if oleaphBase != nil {\n			return state.oleaphTypes(ctxt, sl)\n		}\n"),
			after("		state.datsize = aligner(state, state.datsize, s)\n", "		state.datsize = state.oleaphPut(sect, s, state.datsize)\n"),
			before("	state.oleaphOwn()\n", "	// Assign runtime.end to the last section of data segment.\n"),
			after("		ctxt.datap = append(ctxt.datap, state.data[symn]...)\n	}\n", "	oleaphListed(ctxt)\n"),
			before("	oleaphText(ctxt)\n", "	text := ctxt.xdefine(\"runtime.text\", sym.STEXT, 0)\n"),
			before("	oleaphAddress(ctxt)\n", "	ldr := ctxt.loader\n	var (\n		rodata  = "),
			after("	ctxt.xdefine(\"runtime.end\", sym.SBSS, int64(Segdata.Vaddr+Segdata.Length))\n", "	oleaphAddressed(ctxt)\n"),
		}},
		{"cmd/link/internal/loader/loader.go", "b85dcd0c6f017f2455ba2d553bc20fd8b29105a98e4b6a6a0293ff32f6eca204", []edit{
			after("type Loader struct {\n", "	oleaphBase uint32 // the objects before this one are of the base\n\n"),
			after("		if s, existed := checkHash(); existed {\n", "			if siz > s.size && l.oleaphKeeps(s.sym, r) {\n				addToHashMap(symAndSize{i, siz})\n				addToGlobal()\n				return i\n			}\n"),
			{"			if oldsz < sz {\n				// new symbol overwrites old symbol.\n				l.objSyms[oldi] = objSym{r.objidx, li}\n			}\n		}\n", "			if oldsz < sz && !l.oleaphKeeps(oldi, r) {\n				// new symbol overwrites old symbol.\n				l.objSyms[oldi] = objSym{r.objidx, li}\n			}\n		}\n"},
		}},
		{"cmd/link/internal/wasm/asm.go", "1538a8b55ae94db9c094c53f2785cb607180eb88b7febb7e024af1b8b9647dd9", []edit{
			before("	sections = ld.OleaphSections(sections)\n\n", "	dataSects = make([]wasmDataSect, len(sections))\n"),
		}},
	}
	linkerAdded = []added{
		{"cmd/link/internal/ld/oleaph.go", "patches/link_oleaph.go.txt"},
		{"cmd/link/internal/loader/oleaph.go", "patches/loader_oleaph.go.txt"},
	}
)
