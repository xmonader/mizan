// Strings: build a 200 000-line text by appending, split it into lines and fields, replace,
// search, join, and sum the numbers a regular expression finds in the first 20 000 lines.
package main

import (
	"fmt"
	"regexp"
	"strconv"
	"strings"
	"unicode/utf8"
)

func main() {
	var b strings.Builder
	for i := 0; i < 200000; i++ {
		fmt.Fprintf(&b, "line %d: key%d=value%d;\n", i, i%97, i*7%1000)
	}
	text := b.String()
	fields, sevens := 0, 0
	var lines []string
	for _, line := range strings.Split(strings.TrimSuffix(text, "\n"), "\n") {
		fields += len(strings.Split(line, "="))
		if strings.Contains(line, "777") {
			sevens++
		}
		lines = append(lines, strings.ToUpper(strings.ReplaceAll(line, "value", "v")))
	}
	joined := strings.Join(lines, "|")
	total := 0
	re := regexp.MustCompile(`V(\d+)`)
	for _, m := range re.FindAllString(strings.Join(lines[:20000], "\n"), -1) {
		n, _ := strconv.Atoi(m[1:])
		total += n
	}
	fmt.Println(utf8.RuneCountInString(text), fields, sevens, utf8.RuneCountInString(joined), total)
}
