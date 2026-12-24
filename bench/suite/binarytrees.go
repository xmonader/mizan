// The binary-trees benchmark of the Computer Language Benchmarks Game, max depth 16
// (single-threaded, garbage collected).
package main

import "fmt"

type Node struct{ l, r *Node }

func make_(d int) *Node {
	if d == 0 {
		return nil
	}
	return &Node{make_(d - 1), make_(d - 1)}
}

func check(t *Node) int {
	if t == nil {
		return 1
	}
	return 1 + check(t.l) + check(t.r)
}

func main() {
	maxDepth := 16
	stretch := maxDepth + 1
	fmt.Printf("stretch tree of depth %d\t check: %d\n", stretch, check(make_(stretch)))
	longLived := make_(maxDepth)
	for d := 4; d <= maxDepth; d += 2 {
		iters := 1 << (maxDepth - d + 4)
		s := 0
		for i := 0; i < iters; i++ {
			s += check(make_(d))
		}
		fmt.Printf("%d\t trees of depth %d\t check: %d\n", iters, d, s)
	}
	fmt.Printf("long lived tree of depth %d\t check: %d\n", maxDepth, check(longLived))
}
