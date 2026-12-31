// Command program does with the standard library what apps do with it: the functions that it uses are
// those that apps share. It is linked, never run.
package main

import (
	"bufio"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/csv"
	"encoding/hex"
	"encoding/json"
	jsonv2 "encoding/json/v2"
	"encoding/xml"
	"errors"
	"fmt"
	"html/template"
	"io"
	"io/fs"
	"log"
	"log/slog"
	"math/big"
	mrand "math/rand/v2"
	"mime/multipart"
	"net/http"
	"net/http/httputil"
	"net/mail"
	"net/url"
	"os"
	"path"
	"path/filepath"
	"reflect"
	"regexp"
	"runtime/debug"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	_ "github.com/perforate-org/oleaph-go/internal/base"
)

type message struct {
	Text string    `json:"text"`
	At   time.Time `json:"at"`
}

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /pages/{page}", page)
	mux.HandleFunc("POST /messages", keep)
	mux.HandleFunc("/other", other)
	mux.Handle("GET /files/", http.StripPrefix("/files", http.FileServerFS(os.DirFS("."))))
	log.Fatal(http.ListenAndServe("", mux))
}

func page(w http.ResponseWriter, r *http.Request) {
	shown, err := template.New("page").Funcs(template.FuncMap{"upper": strings.ToUpper}).Parse(`<p title="{{.At}}">{{.Text | upper}}</p>`)
	if err != nil {
		http.Error(w, err.Error(), http.StatusInternalServerError)
		return
	}
	http.SetCookie(w, &http.Cookie{Name: "page", Value: r.PathValue("page"), Expires: time.Now().Add(time.Hour)})
	_ = shown.Execute(w, message{Text: r.URL.Query().Get("text"), At: time.Now()})
}

func keep(w http.ResponseWriter, r *http.Request) {
	defer func() {
		if why := recover(); why != nil {
			slog.Error("failed", "why", why, "stack", string(debug.Stack()))
		}
	}()
	var said message
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&said); err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	kept, err := jsonv2.Marshal(said)
	if err != nil || jsonv2.Unmarshal(kept, &said) != nil {
		panic(err)
	}
	w.Header().Set("Content-Type", "application/json")
	encoder := json.NewEncoder(w)
	encoder.SetIndent("", "  ")
	_ = encoder.Encode([]any{said, map[string]any{"n": 1, "f": 1.5, "raw": json.RawMessage(kept)}})
}

func other(w http.ResponseWriter, r *http.Request) {
	ctx, cancel := context.WithTimeout(r.Context(), time.Second)
	defer cancel()
	mac := hmac.New(sha256.New, []byte(rand.Text()))
	_, _ = io.Copy(mac, r.Body)
	fmt.Fprintln(w, hex.EncodeToString(mac.Sum(nil)), base64.URLEncoding.EncodeToString(mac.Sum(nil)), mrand.IntN(10), ctx.Err())

	if err := r.ParseMultipartForm(1 << 20); errors.Is(err, http.ErrNotMultipart) {
		http.Redirect(w, r, "/", http.StatusSeeOther)
	}
	form := multipart.NewWriter(w)
	_ = form.WriteField("a", r.FormValue("a"))
	user, _, _ := r.BasicAuth()
	address, _ := mail.ParseAddress(user)
	to, _ := url.Parse(r.Referer())
	(&httputil.ReverseProxy{Rewrite: func(p *httputil.ProxyRequest) { p.SetURL(to) }}).ServeHTTP(w, r)

	packed := gzip.NewWriter(w)
	table := csv.NewWriter(packed)
	_ = table.Write([]string{strconv.Quote(address.String()), path.Base(r.URL.Path), filepath.Ext(r.URL.Path)})
	table.Flush()
	_ = packed.Close()
	if unpacked, err := gzip.NewReader(r.Body); err == nil {
		lines := bufio.NewScanner(unpacked)
		for lines.Scan() {
			fmt.Fprint(w, regexp.MustCompile(lines.Text()).ReplaceAllString(user, "$1"))
		}
	}
	_ = xml.NewEncoder(w).Encode(message{})
	_ = xml.NewDecoder(r.Body).Decode(&message{})

	var once sync.Once
	once.Do(func() {
		_ = fs.WalkDir(os.DirFS("."), ".", func(string, fs.DirEntry, error) error { return nil })
	})
	when, _ := time.Parse(time.RFC3339, user)
	// Refused in a call, but all that the runtime of Go asks of WASI is asked for by every app then.
	_ = errors.Join(os.Mkdir(user, 0), os.Rename(user, user), os.Link(user, user), os.Symlink(user, user), os.Chtimes(user, when, when))
	names := reflect.ValueOf(message{}).Type()
	all := make([]string, names.NumField())
	for i := range all {
		all[i] = names.Field(i).Name
	}
	sort.Strings(all)
	sum, _ := new(big.Int).SetString(user, 10)
	logger := slog.New(slog.NewJSONHandler(&bytes.Buffer{}, nil))
	logger.InfoContext(ctx, "asked", slog.Group("of", "all", all, "sum", sum, "when", when.Format(time.RFC1123)))
}
