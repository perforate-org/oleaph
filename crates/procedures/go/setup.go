package oleaph

import (
	jsonv2 "encoding/json/v2"
	"fmt"

	"github.com/perforate-org/oleaph-go/internal/calls"
	"github.com/perforate-org/oleaph-go/internal/host"
)

// setup is the procedure that the database calls to set up an app: no one else may.
const setup = "oleaph:setup"

// Setup has run be called once, as the app is installed in a space for the first time and before it
// takes a request: it writes what the app begins with. Call Setup in main.
//
//	type Config struct {
//		Title string   `json:"title"`
//		Owner oleaph.Principal `json:"owner"`
//	}
//
//	oleaph.Setup(func(c Config) error {
//		if c.Title == "" {
//			return errors.New("give the site a title")
//		}
//		title.Set(c.Title)
//		return nil
//	})
//
// A Config is read from the JSON that whoever installs the app says of the space, and is its zero value
// if they say nothing. A field that it has not is an error.
//
// Where run returns an error or panics, the app is not installed, and nothing that it wrote is kept.
// Whoever installs it is told what the error says.
func Setup[Config any](run func(Config) error) {
	calls.Declare(setup, func(args [][]byte) ([]byte, error) {
		var config Config
		if len(args) > 0 && len(args[0]) > 0 {
			if err := jsonv2.Unmarshal(args[0], &config, jsonv2.RejectUnknownMembers(true)); err != nil {
				return nil, fmt.Errorf("the app takes no such settings: %w", err)
			}
		}
		return nil, run(config)
	})
	calls.Describe(calls.Card{Name: setup, Description: "Sets up the app.", Access: host.Writes})
}
