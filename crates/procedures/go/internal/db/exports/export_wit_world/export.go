// Package export_wit_world is what the exports of an app run, which are generated: its procedures.
package export_wit_world

import (
	wit "go.bytecodealliance.org/pkg/wit/types"

	"github.com/perforate-org/oleaph-go/internal/calls"
	cards "github.com/perforate-org/oleaph-go/internal/db/imports/oleaph_db_cards"
	"github.com/perforate-org/oleaph-go/internal/host"
)

// Call runs the procedure name.
func Call(name string, _, args [][]byte) wit.Result[[]byte, []byte] {
	host.Begin()
	said, err := calls.Run(name, args)
	if err != nil {
		return wit.Err[[]byte, []byte]([]byte(err.Error()))
	}
	return wit.Ok[[]byte, []byte](said)
}

// Catalog is the cards of the procedures.
func Catalog() []cards.Card {
	var told []cards.Card
	for _, card := range calls.Cards() {
		access := cards.Access_Update
		if card.Access == host.Reads {
			access = cards.Access_Query
		}
		said := cards.Card{Name: card.Name, Description: card.Description, Access: access, Results: card.Results}
		for _, p := range card.Parameters {
			said.Parameters = append(said.Parameters, cards.Parameter{
				Name: p.Name, Description: p.Description, Kind: uint8(p.Kind), Required: p.Need == calls.Required,
			})
		}
		told = append(told, said)
	}
	return told
}
