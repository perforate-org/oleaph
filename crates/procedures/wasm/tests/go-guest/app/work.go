package main

import (
	"encoding/json"
	"fmt"
	"math"
	"net/http"
	"slices"
	"strconv"
)

// work does what a processor or the order of goroutines could change the outcome of.
func work(w http.ResponseWriter, _ *http.Request) {
	one, two := make(chan int), make(chan int)
	for i := range 8 {
		go func() { one <- i }()
		go func() { two <- -i }()
	}
	var came []int
	for range 16 {
		select {
		case i := <-one:
			came = append(came, i)
		case i := <-two:
			came = append(came, i)
		}
	}
	numbers := map[string]float64{}
	sum := 0.0
	for i := range 200 {
		x := float64(i) / 7
		y := math.Sin(x)*math.Exp(-x) + math.Pow(x, 1.1) - math.Cbrt(x)
		numbers[strconv.Itoa(i)] = math.FMA(x, y, sum)
		sum += y
	}
	zero := 0.0
	for _, odd := range []float64{zero / zero, math.Inf(1) - math.Inf(1), math.Sqrt(-1), math.Log(-1)} {
		came = append(came, int(math.Float64bits(odd)>>51))
	}
	slices.SortFunc(came[:8], func(a, b int) int { return a*a - b*b })
	_ = json.NewEncoder(w).Encode(numbers)
	fmt.Fprint(w, came, sum)
}
