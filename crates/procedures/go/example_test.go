package oleaph_test

import (
	"fmt"
	"time"

	"github.com/perforate-org/oleaph-go"
)

// A place in a ranking: they sort by score, and then by name.
type place struct {
	Score uint64
	Name  string
}

// Ranking keeps the score of each player, and the same scores in order.
type Ranking struct {
	scores oleaph.Map[string, uint64]
	order  oleaph.Set[place]
}

func (r Ranking) Set(name string, score uint64) {
	if old, ok := r.scores.Get(name); ok {
		r.order.Delete(place{old, name})
	}
	r.scores.Put(name, score)
	r.order.Add(place{score, name})
}

var (
	users    = oleaph.NewMap[string, string]("users")
	likes    = oleaph.NewSet[string]("likes")
	messages = oleaph.NewJournal[string]("messages", oleaph.MaxLength(10_000))
	waiting  = oleaph.NewQueue[string]("waiting")
	comments = oleaph.NewLimit("comments", 2, 10*time.Second)
	text     = oleaph.NewVolume("text")
	game     = oleaph.NewType("ranking", func(s oleaph.Scope) Ranking {
		return Ranking{s.Map[string, uint64]("scores"), s.Set[place]("order")}
	}).Named("game")
)

func ExampleMap() {
	users.Put("bob", "Bob")
	users.Put("ann", "Ann")
	users.Put("cat", "Cat")
	for id, name := range users.From("b") {
		fmt.Println(id, name)
	}
	// Output:
	// bob Bob
	// cat Cat
}

func ExampleSet() {
	fmt.Println(likes.Of("post").Add("ann"), likes.Of("post").Add("ann"), likes.Of("another").Has("ann"))
	// Output: true false false
}

func ExampleJournal() {
	fmt.Println(messages.Of("room").Append("hi", "ho", "bye"))
	for number, message := range messages.Of("room").Last(2) {
		fmt.Println(number, message)
	}
	// Output:
	// 0
	// 1 ho
	// 2 bye
}

func ExampleQueue() {
	waiting.Push("ann", "bob", "cat")
	fmt.Println(waiting.PopN(2), waiting.Len())
	// Output: [ann bob] 1
}

func ExampleLimit() {
	for range 3 {
		fmt.Println(comments.Of("ann").Take().OK)
	}
	// Output:
	// true
	// true
	// false
}

func ExampleVolume() {
	text.Grow(1)
	_, _ = text.WriteAt([]byte("hello"), 100)
	read := make([]byte, 5)
	_, _ = text.ReadAt(read, 100)
	fmt.Printf("%s", read)
	// Output: hello
}

func ExampleType() {
	game.Of("room").Set("ann", 10)
	game.Of("room").Set("bob", 20)
	game.Of("room").Set("ann", 30)
	for at := range game.Of("room").order.Backward() {
		fmt.Println(at.Name, at.Score)
	}
	// Output:
	// ann 30
	// bob 20
}
