# graph

Graphs over any ordered key: traversals, shortest paths, topological order and components.

```toml
[dependencies]
graph = { path = "../graph" }
```

```mizan
module main

import graph.graph.{Graph}

fn main(sys: System) {
  var roads: Graph[String] = Graph.undirected()
  roads.add_edge("Cairo", to: "Tanta", weight: 93)
  roads.add_edge("Tanta", to: "Alexandria", weight: 128)
  match roads.shortest_path("Cairo", to: "Alexandria") {
    Some(p) => sys.out.print_line("${p.nodes.join(", ")}: ${p.cost} km")
    None => sys.out.print_line("no way")
  }
}
```

## The graph

`Graph.directed()` or `Graph.undirected()`, then `add_node`, `add_edge(from, to:, weight:)` and
`remove_edge`. There is at most one edge from one node to another, with a weight of 0 or more
(1 if not said). `neighbors`, `predecessors`, `weight`, `has_node`, `nodes` and `len` read it.

## Algorithms

| Call | Gives |
| --- | --- |
| `breadth_first(start)`, `depth_first(start)` | the nodes that can be reached, in that order |
| `shortest_path(from, to:)` | a cheapest `GraphPath { nodes, cost }`, or `None` (Dijkstra) |
| `distances(from)` | the least cost to every node that can be reached |
| `topological_order()` | every node before what it has edges to, or `Err` with a cycle |
| `components()` | the groups that edges join, direction aside |
| `strong_components()` | the groups whose nodes all reach each other, each before the groups with edges to it (Tarjan) |

Answers are the same on every run and every backend: ties go to the node that was added first.
None of the algorithms recurses, so long chains do not grow the stack. Costs that would pass
`Int.MAX` stay at it.

## Tests

`mizan pkg lock pkg/graph/tests && mizan run pkg/graph/tests`: examples, a chain of 50000 nodes,
and 600 random graphs checked against Floyd-Warshall and the plain recursive walk.
