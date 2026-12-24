// JSON: build a document of 20 000 objects, serialize it, parse it back and read every
// field, three times (encoding/json with typed structs, as Go programs use it).
package main

import (
	"encoding/json"
	"fmt"
	"os"
)

type Item struct {
	ID    int      `json:"id"`
	Name  string   `json:"name"`
	Price float64  `json:"price"`
	Tags  []string `json:"tags"`
	OK    bool     `json:"ok"`
}

type Doc struct {
	Items []Item `json:"items"`
}

func main() {
	doc := Doc{}
	for i := 0; i < 20000; i++ {
		doc.Items = append(doc.Items, Item{i, fmt.Sprintf("item-%d", i), float64(i) * 1.5, []string{"a", "b\"q"}, i%3 == 0})
	}
	nbytes, ids, oks := 0, 0, 0
	price := 0.0
	for round := 0; round < 3; round++ {
		text, err := json.Marshal(doc)
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		if len(text) == 0 {
			nbytes++
		}
		var back Doc
		if err := json.Unmarshal(text, &back); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		for _, it := range back.Items {
			ids += it.ID
			price += it.Price
			if it.OK {
				oks++
			}
			nbytes += len(it.Name)
		}
	}
	fmt.Printf("%d %d %.1f %d\n", nbytes, ids, price, oks)
}
