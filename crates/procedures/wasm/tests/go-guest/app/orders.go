package main

import (
	"encoding/json"
	"net/http"
)

type order struct {
	ID    int64             `json:"id"`
	Item  string            `json:"item"`
	Price float64           `json:"price"`
	Notes map[string]string `json:"notes,omitempty"`
	Parts []order           `json:"parts"`
}

// dearer answers the orders that it is sent, at twice the price.
func dearer(w http.ResponseWriter, r *http.Request) {
	var orders []order
	if err := json.NewDecoder(r.Body).Decode(&orders); err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	for i := range orders {
		orders[i].Price *= 2
	}
	_ = json.NewEncoder(w).Encode(orders)
}
