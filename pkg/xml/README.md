# xml

XML 1.0 with namespaces: a pull parser, a tree and a writer.

```mizan fragment
import xml.doc.{XmlElement, XmlReader, XmlEvent, XmlLimits}

let feed = XmlElement.parse(text)?
for entry in feed.elements() {
  out.print_line(entry.child("title").map(fn(t) => t.text()).or(""))
}

var r = XmlReader.new(text, limits: XmlLimits.default())   // for large documents
while true {
  match r.next()? {
    Some(XmlStart(name: name, namespace: ns, attributes: attrs)) => ...
    Some(_) => ()
    None => break
  }
}
```

| Item | |
| --- | --- |
| `XmlElement` | `name` (as written), `namespace` (URI), `attributes`, `children: List[XmlNode]` |
| `XmlElement.parse(text)`, `parse_with(text, limits:)` | the root element, or `XmlError { message, line, column }` |
| `new`, `set_attribute`, `add`, `add_text` | building |
| `elements`, `child(name)`, `attribute(name)`, `text`, `local_name` | reading |
| `stringify()` | the element as XML; `Err` for a bad name or a character XML cannot hold |
| `XmlReader.new(text, limits:)`, `next()` | `XmlStart`, `XmlEnd`, `XmlChars`, `XmlNote`, `XmlInstruction`; one run of text may come in pieces |
| `XmlLimits` | `max_depth` 200, `max_attributes` 1000, `max_namespaces` 1000 |

## Safety

- A `<!DOCTYPE` is an error. So there are no internal or external entities, no entity expansion and
  nothing is fetched. `&lt; &gt; &amp; &apos; &quot;` and character references are resolved.
- Depth, attributes and namespace declarations are bounded; parsing is linear.

## Not supported

Encodings other than UTF-8 (the text is a `String` already), DTDs and validation, XML 1.1, XPath.
`namespace` of built elements is not used by the writer: declare prefixes with `xmlns` attributes.

## Tests

`mizan pkg lock pkg/xml/tests && mizan run pkg/xml/tests`.
