// The app of tests/go_space.rs, that uses the rest of what a space has: its graph, its search index, its
// objects, and what an app says of itself as it is installed.
package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"slices"
	"time"

	"github.com/perforate-org/oleaph-go"
)

type config struct {
	Title string `json:"title"`
}

type userV1 struct{ First, Last string }

type user struct{ Name string }

type person struct {
	Name    string
	Age     *int
	Balance oleaph.Decimal
	Born    oleaph.Date
	Seen    time.Time
	Tags    []string
}

var (
	title    = oleaph.NewCell[string]("title")
	notes    = oleaph.NewMap[string, string]("notes")
	users    = oleaph.NewMap[string, user]("users")
	byName   = oleaph.NewMap[string, string]("byName")
	stock    = oleaph.NewMap[string, int]("stock")
	pictures = oleaph.NewBucket("pictures")
)

func main() {
	oleaph.Setup(func(c config) error {
		if c.Title == "" {
			return errors.New("give it a title")
		}
		title.Set(c.Title)
		return nil
	})
	oleaph.Migrate(oleaph.Migrations{
		2: oleaph.Change(users,
			func(u userV1) user { return user{u.First + " " + u.Last} },
			func(u user) userV1 { return userV1{First: u.Name} }),
		3: oleaph.Each(users, func(id string, u user, _ oleaph.Place) { byName.Put(u.Name, id) }),
		4: oleaph.Once(func() { stock.Put("coffee", 100) }),
	})
	oleaph.LimitRequests("POST /people/{name}", oleaph.EachAddress, 100, time.Minute)
	oleaph.LimitFuel("/", oleaph.EachCaller, 20e9, 24*time.Hour)

	http.HandleFunc("POST /people/{name}", insert)
	http.HandleFunc("GET /people", people)
	http.HandleFunc("GET /insert", insert)
	http.HandleFunc("GET /mine", func(w http.ResponseWriter, _ *http.Request) {
		names, err := oleaph.ForCaller.GQL[*string]("MATCH (p:Person) RETURN p.name")
		answer(w, names, err)
	})
	http.HandleFunc("GET /wrong", func(w http.ResponseWriter, _ *http.Request) {
		_, err := oleaph.GQL[string]("MATCH (p:Person RETURN p.name")
		answer(w, errors.Is(err, oleaph.ErrInvalidArgument), nil)
	})
	http.HandleFunc("GET /find/{word}", func(w http.ResponseWriter, r *http.Request) {
		answer(w, notes.Search(r.PathValue("word"), 2), nil)
	})
	http.HandleFunc("GET /title", func(w http.ResponseWriter, _ *http.Request) {
		held, _ := title.Get()
		answer(w, held, nil)
	})
	oleaph.Update("objects", "Keeps files", objects)
	oleaph.Serve(http.DefaultServeMux)
}

// answer is said in JSON, unless there is an err.
func answer(w http.ResponseWriter, said any, err error) {
	if err != nil {
		w.WriteHeader(http.StatusConflict)
		said = err.Error()
	}
	_ = json.NewEncoder(w).Encode(said)
}

func insert(w http.ResponseWriter, r *http.Request) {
	names, err := oleaph.GQL[string](
		`INSERT (p:Person {name: $name, age: $age, balance: $balance, born: $born, seen: $seen, tags: $tags})
		RETURN p.name`,
		oleaph.Params{
			"name": r.PathValue("name"), "age": 41, "balance": oleaph.Decimal("12.50"),
			"born": oleaph.Date{Year: 1985, Month: time.May, Day: 6}, "seen": time.Now(), "tags": []string{"a", "b"},
		})
	answer(w, names, err)
}

func people(w http.ResponseWriter, _ *http.Request) {
	inGQL, err := oleaph.GQL[person](
		`MATCH (p:Person)
		RETURN p.name AS name, p.age AS age, p.balance AS balance, p.born AS born, p.seen AS seen, p.tags AS tags
		ORDER BY name`)
	if err != nil {
		answer(w, nil, err)
		return
	}
	inSQL, err := oleaph.SQL[person](
		`SELECT name, age, balance, born, seen, tags FROM "Person" WHERE age > $1 ORDER BY name`, 40)
	answer(w, map[string]any{"gql": inGQL, "sql": inSQL}, err)
}

func objects(of struct{ ID []byte }) (map[string]any, error) {
	said := map[string]any{"made": []bool{pictures.Create(), pictures.Create()}}
	soon := time.Now().Add(time.Hour)
	put := pictures.Put("a", oleaph.Upload{
		Body: []byte("hello"), ContentType: "text/plain", Metadata: map[string]string{"by": "ann"},
	})
	said["put"] = fmt.Sprintf("%d %s %d %v %d", put.Size, put.ContentType, len(put.ETag), put.Metadata, put.Created.UnixMilli())
	pictures.Put("b", oleaph.Upload{})
	head, _ := pictures.Head("b")
	said["head"] = head.ContentType
	body, _ := pictures.Get("a")
	said["get"] = string(body)
	_, there := pictures.Get("none")
	_, again := pictures.PutNew("a", oleaph.Upload{})
	said["none"] = []bool{there, again}
	pictures.Vouch(of.ID, oleaph.Voucher{Prefix: "a", Access: oleaph.ToRead, Until: soon})
	pictures.Vouch(make([]byte, 32), oleaph.Voucher{Access: oleaph.ToWrite, Until: soon})
	pictures.Revoke(make([]byte, 32))
	pictures.Open("a", soon)
	pictures.Open("b", soon)
	pictures.Close("b")
	pictures.Put("c/d", oleaph.Upload{})
	pictures.Delete("b")
	var all, under []string
	for key := range pictures.All() {
		all = append(all, key)
	}
	for key := range pictures.Under("c/") {
		under = append(under, key)
	}
	said["listed"] = slices.Concat(all, under)
	return said, nil
}
