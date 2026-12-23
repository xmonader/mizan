// Word frequency: read a text file, split it into words on whitespace, lowercase them,
// count them in a map and print the ten most frequent (ties by word).
package main

import (
	"bufio"
	"fmt"
	"os"
	"sort"
	"strings"
)

func main() {
	data, err := os.ReadFile(os.Args[1])
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	counts := map[string]int{}
	total := 0
	for _, w := range strings.Fields(string(data)) {
		counts[strings.ToLower(w)]++
		total++
	}
	type entry struct {
		w string
		n int
	}
	es := make([]entry, 0, len(counts))
	for w, n := range counts {
		es = append(es, entry{w, n})
	}
	sort.Slice(es, func(i, j int) bool {
		if es[i].n != es[j].n {
			return es[i].n > es[j].n
		}
		return es[i].w < es[j].w
	})
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	fmt.Fprintf(out, "%d words, %d distinct\n", total, len(counts))
	for _, e := range es[:10] {
		fmt.Fprintf(out, "%d %s\n", e.n, e.w)
	}
}
