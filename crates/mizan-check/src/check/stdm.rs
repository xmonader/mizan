//! Types of the standard library's built-in methods, static functions and capability fields
//! (docs/stdlib.md). Names that the C backend implements are listed in `mizan-codegen-c`.

use super::*;

fn n(s: &str) -> String {
    s.to_string()
}

/// Top-level names declared by each loaded `std.*` module written in Mizan.
pub(super) fn std_item_names(modules: &[Module]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for m in modules {
        let Some(name) = &m.name else { continue };
        let p = name.join(".");
        if !p.starts_with("std.") {
            continue;
        }
        let variants = m.items.iter().filter_map(|it| if let ItemKind::Enum(e) = &it.kind { Some(&e.variants) } else { None });
        let variants = variants.flatten().map(|v| v.name.clone());
        let names = m.items.iter().filter_map(|it| match &it.kind {
            ItemKind::Record(r) => Some(r.name.clone()),
            ItemKind::Enum(e) => Some(e.name.clone()),
            ItemKind::Alias(a) => Some(a.name.clone()),
            ItemKind::Trait(t) => Some(t.name.clone()),
            ItemKind::Fn(f) => Some(f.name.clone()),
            _ => None,
        });
        out.entry(p).or_default().extend(names.chain(variants));
    }
    out
}

impl<'a> Ck<'a> {
    /// `(parameters, result, mutates the receiver, resolution name)` of a std built-in method.
    pub(super) fn std_method(&mut self, e: &'a Expr, rt: &Ty, name: &str) -> Option<(Vec<Ty>, Ty, bool, String)> {
        use Ty::*;
        let f = |ps: Vec<Ty>, r: Ty| Ty::Fn(ps, Box::new(r));
        let set = |t: Ty| Ty::Named("Set".into(), vec![t]);
        let path = || Ty::named("Path");
        let fserr = |t: Ty| Ty::result(t, Ty::named("FsError"));
        let pure = |ps: Vec<Ty>, r: Ty, res: &str| Some((ps, r, false, n(res)));
        match (rt, name) {
            // `message.core_panic()`: how the built-ins written in Mizan stop with their message.
            (Str, "core_panic") if [self.core_file, self.binary_file].contains(&Some(e.span.file)) => pure(vec![], Never, "core_panic"),
            // Primitives behind std.crypto; only that module can name them.
            (Named(s, _), _) if s == "Bytes" && Some(e.span.file) == self.crypto_file && matches!(name, "sha1" | "sha256" | "sha512" | "crc32" | "ct_eq" | "sigverify" | "run") => {
                let res = format!("crypto_{name}");
                match name {
                    "crc32" => pure(vec![Int], Int, &res),
                    "ct_eq" => pure(vec![Ty::named("Bytes")], Bool, &res),
                    "sigverify" => pure(vec![Int, Ty::named("Bytes"), Ty::named("Bytes")], Int, &res),
                    "run" => pure(vec![Int, Ty::named("Bytes"), Ty::named("Bytes")], Ty::option(Ty::named("Bytes")), &res),
                    _ => Some((vec![Ty::named("Bytes"), Int], Unit, true, res)),
                }
            }
            (Named(s, _), _) if s == "Bytes" => {
                let bytes = || Ty::named("Bytes");
                let res = format!("bytes_{name}");
                let change = |ps: Vec<Ty>| Some((ps, Unit, true, res.clone()));
                match name {
                    "len" => pure(vec![], Int, &res),
                    "is_empty" => pure(vec![], Bool, &res),
                    "get" => pure(vec![Int], Ty::option(Int), &res),
                    "slice" => pure(vec![Int, Int], bytes(), &res),
                    "take" | "skip" => pure(vec![Int], bytes(), &res),
                    "concat" => pure(vec![bytes()], bytes(), &res),
                    "index_of" => pure(vec![bytes()], Ty::option(Int), &res),
                    "starts_with" | "ends_with" => pure(vec![bytes()], Bool, &res),
                    "to_list" => pure(vec![], Ty::list(Int), &res),
                    "to_text" => pure(vec![], Ty::result(Str, Str), &res),
                    "to_text_lossy" => pure(vec![], Str, &res),
                    "u16_le" | "u16_be" | "u32_le" | "u32_be" | "i64_le" | "i64_be" => pure(vec![Int], Ty::option(Int), &res),
                    "push" | "push_u16_le" | "push_u16_be" | "push_u32_le" | "push_u32_be" | "push_i64_le" | "push_i64_be" => change(vec![Int]),
                    "append" => change(vec![bytes()]),
                    "append_slice" => change(vec![bytes(), Int, Int]),
                    "append_back" => change(vec![Int, Int]),
                    "append_text" => change(vec![Str]),
                    "set_u32_le" => change(vec![Int, Int]),
                    "match_length" => pure(vec![Int, Int, Int], Int, &res),
                    "slice_text" => pure(vec![Int, Int], Str, &res),
                    _ => None,
                }
            }
            (Named(o, _), "write_bytes") if o == "Out" => pure(vec![Ty::named("Bytes")], Unit, "out_write_bytes"),
            (Named(o, _), "is_terminal") if o == "Out" => pure(vec![], Bool, "out_is_terminal"),
            (Named(o, _), "width") if o == "Out" => pure(vec![], Ty::option(Int), "out_width"),
            (Named(o, _), "height") if o == "Out" => pure(vec![], Ty::option(Int), "out_height"),
            (Named(o, _), "set_screen") if o == "Out" => pure(vec![Str, Str], Unit, "out_screen"),
            (Named(o, _), "resumes") if o == "Out" => pure(vec![], Int, "out_resumes"),
            (Named(o, _), "suspend") if o == "Out" => pure(vec![], Unit, "out_suspend"),
            (Named(p, _), "is_null") if p == "Ptr" => pure(vec![], Bool, "ptr_is_null"),
            (Named(p, _), "copy_bytes" | "copy_cstr") if p == "Ptr" => {
                if !self.trusted_files.contains(&e.span.file) {
                    self.err("M0126", e.span, format!("`Ptr.{name}` reads memory through a raw pointer, so it is only allowed inside a trusted module"));
                }
                let params = if name == "copy_bytes" { vec![Int] } else { Vec::new() };
                pure(params, Ty::named("Bytes"), &format!("ptr_{name}"))
            }
            (Str, "index_of") => pure(vec![Str], Ty::option(Int), "str_find"),
            (Str, "replace") => pure(vec![Str, Str], Str, "replace"),
            (Str, "slice") => pure(vec![Int, Int], Str, "str_slice"),
            (Str, "repeat") => pure(vec![Int], Str, "repeat"),
            (Str, "pad_left" | "pad_right") => pure(vec![Int, Str], Str, name),
            (Str, "to_upper") => pure(vec![], Str, "uppercase"),
            (Str, "to_lower") => pure(vec![], Str, "lowercase"),
            (Str, "codes") => pure(vec![], Ty::list(Int), "codes"),
            (Int, "to_char") => pure(vec![], Str, "to_char"),
            (Int, "pow") => pure(vec![Int], Int, "pow"),
            (Int, "checked_pow") => pure(vec![Int], Ty::option(Int), "checked_pow"),
            (Int, "gcd") => pure(vec![Int], Int, "gcd"),
            (Int, "isqrt") => pure(vec![], Int, "isqrt"),
            (Int, "clamp") => pure(vec![Int, Int], Int, "clamp"),
            (Int, "bit_and" | "bit_or" | "bit_xor" | "shift_left" | "shift_right" | "wrapping_add" | "wrapping_sub" | "wrapping_mul") => pure(vec![Int], Int, name),
            (Int, "bit_not") => pure(vec![], Int, name),
            // Sized integers (docs/integers.md): the result has the receiver's type.
            (Sized(k), "bit_and" | "bit_or" | "bit_xor" | "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "min" | "max") => pure(vec![Sized(*k)], Sized(*k), name),
            (Sized(k), "shift_left" | "shift_right") => pure(vec![Int], Sized(*k), name),
            (Sized(k), "bit_not") => pure(vec![], Sized(*k), name),
            (Sized(k), "clamp") => pure(vec![Sized(*k), Sized(*k)], Sized(*k), "clamp"),
            (Sized(k), "abs") if k.signed() => pure(vec![], Sized(*k), name),
            (Sized(_), "to_float") => pure(vec![], Float, name),
            (Sized(_), "to_string") => pure(vec![], Str, name),
            (Float, "clamp") => pure(vec![Float, Float], Float, "clamp"),
            (Float, "pow") => pure(vec![Float], Float, "powf"),
            (Float, "format") => pure(vec![Int], Str, "format_float"),
            (Float, "to_bits") => pure(vec![], Int, "float_bits"),
            (Float, "is_nan") => pure(vec![], Bool, "is_nan"),
            // Written in Mizan (core.mz), so every backend computes the same bits.
            (Float, "ln" | "exp" | "log10" | "log2" | "log1p" | "expm1" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh" | "cbrt") => pure(vec![], Float, name),
            (Float, "atan2" | "hypot") => pure(vec![Float], Float, name),
            (Duration, "to_millis") => pure(vec![], Int, "to_millis"),
            (Duration, "add") => pure(vec![Duration], Duration, "dur_add"),
            (Duration, "sub") => pure(vec![Duration], Duration, "dur_sub"),
            // A verb changes the list in place; its participle leaves it alone and returns a new one.
            (List(t), "sort" | "sorted" | "reverse" | "reversed" | "dedup" | "deduped" | "sort_by" | "sorted_by") => {
                let mut ps = vec![];
                match name {
                    "sort" | "sorted" => self.need(t, "Ord", &format!("`.{name}()`"), e.span),
                    "dedup" | "deduped" => self.need(t, "Eq", &format!("`.{name}()`"), e.span),
                    "sort_by" | "sorted_by" => {
                        let k = self.fresh();
                        self.need(&k, "Ord", &format!("the key of `.{name}()`"), e.span);
                        ps.push(f(vec![(**t).clone()], k));
                    }
                    _ => {}
                }
                if matches!(name, "sorted" | "reversed" | "deduped" | "sorted_by") {
                    pure(ps, List(t.clone()), name)
                } else {
                    Some((ps, Unit, true, format!("list_{name}")))
                }
            }
            (List(t), "append") => Some((vec![List(t.clone())], Unit, true, n("list_append"))),
            (List(t), "binary_search") => {
                self.need(t, "Ord", "`.binary_search()`", e.span);
                pure(vec![(**t).clone()], Ty::result(Int, Int), "binary_search")
            }
            (List(t), "zip") => {
                let u = self.fresh();
                pure(vec![Ty::list(u.clone())], Ty::list(Tuple(vec![(**t).clone(), u])), "zip")
            }
            (List(t), "enumerate") => pure(vec![], Ty::list(Tuple(vec![Int, (**t).clone()])), "enumerate"),
            (List(t), "flat_map") => {
                let u = self.fresh();
                pure(vec![f(vec![(**t).clone()], Ty::list(u.clone()))], Ty::list(u), "flat_map")
            }
            (List(t), "find") => pure(vec![f(vec![(**t).clone()], Bool)], Ty::Option(t.clone()), "list_find"),
            (List(t), "index_where") => pure(vec![f(vec![(**t).clone()], Bool)], Ty::option(Int), "index_where"),
            (List(t), "count") => pure(vec![f(vec![(**t).clone()], Bool)], Int, "count"),
            (List(t), "chunks" | "windows") => pure(vec![Int], Ty::list(List(t.clone())), name),
            (List(t), "slice") => pure(vec![Int, Int], List(t.clone()), "list_slice"),
            (List(t), "index_of") => {
                self.need(t, "Eq", "`.index_of()`", e.span);
                pure(vec![(**t).clone()], Ty::option(Int), "index_of")
            }
            (List(t), "min" | "max") => {
                self.need(t, "Ord", &format!("`.{name}()`"), e.span);
                pure(vec![], Ty::Option(t.clone()), if name == "min" { "list_min" } else { "list_max" })
            }
            (List(t), "sum") => {
                let et = self.resolve(t);
                let res = match et {
                    Float => "list_sum_float",
                    Int | Var(_) | Error => "list_sum",
                    other => {
                        let z = self.zonk(&other);
                        self.err("M0305", e.span, format!("`sum` needs a List[Int] or List[Float64], found List[{z}]"));
                        "list_sum"
                    }
                };
                pure(vec![], (**t).clone(), res)
            }
            (List(t), "checked_sum") if matches!(self.resolve(t), Int | Var(_) | Error) => {
                self.unify(t, &Int);
                pure(vec![], Ty::option(Int), "list_checked_sum")
            }
            (List(t), "to_set") => {
                self.need(t, "Ord", "a `Set` element", e.span);
                pure(vec![], set((**t).clone()), "to_set")
            }
            (List(t), "insert") => Some((vec![Int, (**t).clone()], Unit, true, n("list_insert"))),
            (List(t), "remove") => Some((vec![Int], (**t).clone(), true, n("list_remove"))),
            (List(t), "partition") => pure(vec![f(vec![(**t).clone()], Bool)], Tuple(vec![List(t.clone()), List(t.clone())]), "partition"),
            (List(t), "group_by" | "min_by" | "max_by") => {
                let k = self.fresh();
                self.need(&k, "Ord", &format!("the key of `.{name}()`"), e.span);
                let ret = if name == "group_by" { Map(Box::new(k.clone()), Box::new(List(t.clone()))) } else { Ty::Option(t.clone()) };
                pure(vec![f(vec![(**t).clone()], k)], ret, name)
            }
            (List(t), "permutations") => pure(vec![], Ty::list(List(t.clone())), "permutations"),
            (List(t), "combinations") => pure(vec![Int], Ty::list(List(t.clone())), "combinations"),
            (Map(k, v), "first" | "last") => pure(vec![], Ty::option(Tuple(vec![(**k).clone(), (**v).clone()])), name),
            (Map(k, v), "range") => pure(vec![(**k).clone(), (**k).clone()], Map(k.clone(), v.clone()), "map_range"),
            (Map(k, v), "get_or") => pure(vec![(**k).clone(), (**v).clone()], (**v).clone(), "map_get_or"),
            (Map(k, v), "merge") => Some((vec![Map(k.clone(), v.clone())], Unit, true, n("map_merge"))),
            (Map(k, v), "merged") => pure(vec![Map(k.clone(), v.clone())], Map(k.clone(), v.clone()), "map_merged"),
            (Map(k, v), "update") => Some((vec![(**k).clone(), (**v).clone(), f(vec![(**v).clone()], (**v).clone())], Unit, true, n("map_update"))),
            (Named(s, a), _) if s == "Set" => {
                let t = a.first().cloned().unwrap_or(Error);
                match name {
                    "insert" | "remove" => Some((vec![t], Bool, true, format!("set_{name}"))),
                    "contains" => pure(vec![t], Bool, "set_contains"),
                    "union" | "intersection" | "difference" => pure(vec![set(t.clone())], set(t), &format!("set_{name}")),
                    "is_subset" => pure(vec![set(t)], Bool, "set_is_subset"),
                    "len" => pure(vec![], Int, "set_len"),
                    "is_empty" => pure(vec![], Bool, "set_is_empty"),
                    "to_list" => pure(vec![], Ty::list(t), "set_to_list"),
                    _ => None,
                }
            }
            (Named(s, _), _) if s == "Clock" => match name {
                "now" => pure(vec![], Ty::named("Instant"), "clock_now"),
                "ticks" => pure(vec![], Duration, "clock_ticks"),
                "yield_now" => pure(vec![], Unit, "clock_yield"),
                "sleep" | "advance" => pure(vec![Duration], Unit, &format!("clock_{name}")),
                _ => None,
            },
            (Named(s, _), _) if s == "Rng" => match name {
                "int_in" => pure(vec![Int, Int], Int, "rng_int_in"),
                "float" => pure(vec![], Float, "rng_float"),
                "next_u32" => pure(vec![], Int, "rng_next"),
                // Primitives of the built-ins written in Mizan; only they can name them.
                "next_u64" if Some(e.span.file) == self.core_file => pure(vec![], Int, "rng_next_u64"),
                "shuffled" => {
                    let u = self.fresh();
                    pure(vec![Ty::list(u.clone())], Ty::list(u), "rng_shuffled")
                }
                "choice" => {
                    let u = self.fresh();
                    pure(vec![Ty::list(u.clone())], Ty::option(u), "rng_choice")
                }
                _ => None,
            },
            (Named(s, _), _) if s == "In" => {
                let io = |t: Ty| Ty::result(t, Ty::named("IoError"));
                match name {
                    "read_line" => pure(vec![], io(Ty::option(Str)), "in_read_line"),
                    "read_text" => pure(vec![], io(Str), "in_read_text"),
                    "read_bytes" => pure(vec![], io(Ty::named("Bytes")), "in_read_bytes"),
                    "read_some" => pure(vec![], io(Ty::named("Bytes")), "in_some"),
                    "set_raw" => pure(vec![Bool], Bool, "in_raw"),
                    "ready" => pure(vec![Duration], Bool, "in_ready"),
                    // The primitive of the three, which are written in Mizan.
                    "take" if Some(e.span.file) == self.core_file => pure(vec![Bool], io(Ty::named("Bytes")), "in_take"),
                    _ => None,
                }
            }
            (Named(s, _), _) if s == "SecureRandom" => match name {
                "bytes" => pure(vec![Int], Ty::named("Bytes"), "secure_bytes"),
                "next_u64" if Some(e.span.file) == self.core_file => pure(vec![], Int, "secure_next_u64"),
                "int_in" => pure(vec![Int, Int], Int, "secure_int_in"),
                "token_hex" => pure(vec![Int], Str, "secure_token_hex"),
                _ => None,
            },
            (Named(s, _), _) if s == "Env" => match name {
                "get" => pure(vec![Str], Ty::option(Str), "env_get"),
                "vars" => pure(vec![], Ty::list(Tuple(vec![Str, Str])), "env_vars"),
                _ => None,
            },
            (Named(s, _), _) if s == "Signals" => match name {
                "watch" => pure(vec![], Unit, "signals_watch"),
                "requested" => pure(vec![], Bool, "signals_requested"),
                "wait" => pure(vec![Duration], Bool, "signals_wait"),
                "raise" => pure(vec![], Unit, "signals_raise"),
                _ => None,
            },
            (Named(s, _), _) if s == "Process" => match name {
                "run" => pure(vec![Str, Ty::list(Str)], Ty::result(Ty::named("ProcessOutput"), Ty::named("IoError")), "process_run"),
                "exit" => pure(vec![Int], Unit, "process_exit"),
                "only" => pure(vec![Ty::list(Str)], Ty::named("Process"), "process_only"),
                "calls" => pure(vec![], Ty::list(Ty::list(Str)), "process_calls"),
                // Behind `Command`: only std.process can name these.
                "allows" if Some(e.span.file) == self.process_file => pure(vec![Str, Str, Ty::list(Str)], Bool, "process_allows"),
                "start" if Some(e.span.file) == self.process_file => pure(vec![Ty::named("ProcessSpec"), Ty::list(Ty::named("ProcHandle"))], Ty::result(Ty::named("ProcHandle"), Ty::named("IoError")), "process_start"),
                _ => None,
            },
            (Named(s, _), _) if s == "ProcHandle" && Some(e.span.file) == self.process_file => match name {
                "pipe" => pure(vec![Int], Ty::option(Ty::named("PipeStream")), "proc_pipe"),
                "wait" => pure(vec![Bool], Ty::option(Int), "proc_wait"),
                "signal" => pure(vec![Int], Unit, "proc_signal"),
                "finish" => pure(vec![], Unit, "proc_finish"),
                "id" => pure(vec![], Int, "proc_id"),
                "set_deadline" => pure(vec![Duration], Unit, "sock_set_deadline"),
                _ => None,
            },
            (Named(s, _), _) if s == "PipeStream" && Some(e.span.file) == self.process_file => {
                let r = |t: Ty| Ty::result(t, Ty::named("NetError"));
                match name {
                    "read" => pure(vec![Int], r(Ty::named("Bytes")), "tcp_read"),
                    "read_line_max" => pure(vec![Int], r(Ty::option(Str)), "tcp_read_line_max"),
                    "write" => pure(vec![Ty::named("Bytes")], r(Unit), "tcp_write"),
                    "close" => pure(vec![], Unit, "sock_close"),
                    "set_deadline" => pure(vec![Duration], Unit, "sock_set_deadline"),
                    _ => None,
                }
            }
            (Named(s, _), _) if matches!(s.as_str(), "Net" | "TcpListener" | "TcpStream" | "UdpSocket" | "TlsStream" | "TlsListener") => {
                let r = |t: Ty| Ty::result(t, Ty::named("NetError"));
                let tr = |t: Ty| Ty::result(t, Ty::named("TlsError"));
                let bytes = || Ty::named("Bytes");
                // A TLS stream reads and writes like a TCP stream (same built-ins, NetError).
                let s = if s == "TlsStream" && matches!(name, "read" | "read_exact" | "read_line" | "read_line_max" | "read_rest" | "write" | "write_text" | "peer_addr") { "TcpStream" } else { s.as_str() };
                match (s, name) {
                    ("Net", "tls_connect") => pure(vec![Str], tr(Ty::named("TlsStream")), "net_tls_connect"),
                    ("Net", "tls_connect_with") => pure(vec![Str, Ty::named("TlsClientConfig")], tr(Ty::named("TlsStream")), "net_tls_connect_with"),
                    ("Net", "tls_upgrade") => pure(vec![Ty::named("TcpStream"), Str, Ty::named("TlsClientConfig")], tr(Ty::named("TlsStream")), "net_tls_upgrade"),
                    ("Net", "tls_listen") => pure(vec![Str, Ty::named("TlsServerConfig")], tr(Ty::named("TlsListener")), "net_tls_listen"),
                    ("TlsListener", "accept") => pure(vec![], tr(Ty::named("TlsStream")), "tlsl_accept"),
                    ("TlsListener", "port") => pure(vec![], Int, "sock_port"),
                    ("TlsStream", "shutdown") => pure(vec![], Unit, "tcp_shutdown"),
                    ("TlsStream", "alpn") => pure(vec![], Ty::option(Str), "tls_alpn"),
                    ("TlsStream", "server_name") => pure(vec![], Ty::option(Str), "tls_server_name"),
                    ("TlsStream", "version") => pure(vec![], Str, "tls_version"),
                    ("TlsStream", "cipher_suite") => pure(vec![], Str, "tls_cipher_suite"),
                    ("TlsListener", "accept_tcp") => pure(vec![], r(Ty::named("TcpStream")), "tlsl_accept_tcp"),
                    ("TlsListener", "upgrade") => pure(vec![Ty::named("TcpStream")], tr(Ty::named("TlsStream")), "tlsl_upgrade"),
                    ("TlsStream" | "TlsListener", "set_timeout" | "clear_timeout" | "set_deadline" | "clear_deadline" | "time_left" | "close" | "local_addr") => match name {
                        "set_timeout" => pure(vec![Duration], Unit, "sock_set_timeout"),
                        "clear_timeout" => pure(vec![], Unit, "sock_clear_timeout"),
                        "set_deadline" => pure(vec![Duration], Unit, "sock_set_deadline"),
                        "clear_deadline" => pure(vec![], Unit, "sock_clear_deadline"),
                        "time_left" => pure(vec![], Ty::option(Duration), "sock_time_left"),
                        "close" => pure(vec![], Unit, "sock_close"),
                        _ => pure(vec![], Str, "sock_local_addr"),
                    },
                    ("TlsStream" | "TlsListener", _) => None,
                    ("Net", "only") => pure(vec![Str], Ty::named("Net"), "net_only"),
                    ("Net", "only_port") => pure(vec![Int], Ty::named("Net"), "net_only_port"),
                    ("Net", "connect") => pure(vec![Str], r(Ty::named("TcpStream")), "net_connect"),
                    ("Net", "connect_timeout") => pure(vec![Str, Duration], r(Ty::named("TcpStream")), "net_connect_timeout"),
                    ("Net", "monotonic") => pure(vec![], Duration, "net_monotonic"),
                    ("Net", "listen") => pure(vec![Str], r(Ty::named("TcpListener")), "net_listen"),
                    ("Net", "listen_backlog") => pure(vec![Str, Int], r(Ty::named("TcpListener")), "net_listen_backlog"),
                    ("Net", "udp") => pure(vec![Str], r(Ty::named("UdpSocket")), "net_udp"),
                    ("Net", "under") => pure(vec![Ty::named("Path")], Ty::named("Net"), "net_under"),
                    ("Net", "connect_unix") => pure(vec![Ty::named("Path")], r(Ty::named("TcpStream")), "net_connect_unix"),
                    ("Net", "lookup") => pure(vec![Str], r(Ty::list(Str)), "net_lookup"),
                    ("Net", "listen_unix") => pure(vec![Ty::named("Path")], r(Ty::named("TcpListener")), "net_listen_unix"),
                    ("Net", _) => None,
                    (_, "set_timeout") => pure(vec![Duration], Unit, "sock_set_timeout"),
                    (_, "clear_timeout") => pure(vec![], Unit, "sock_clear_timeout"),
                    (_, "set_deadline") => pure(vec![Duration], Unit, "sock_set_deadline"),
                    (_, "clear_deadline") => pure(vec![], Unit, "sock_clear_deadline"),
                    (_, "time_left") => pure(vec![], Ty::option(Duration), "sock_time_left"),
                    (_, "close") => pure(vec![], Unit, "sock_close"),
                    (_, "local_addr") => pure(vec![], Str, "sock_local_addr"),
                    ("TcpListener" | "UdpSocket", "port") => pure(vec![], Int, "sock_port"),
                    ("TcpListener", "accept") => pure(vec![], r(Ty::named("TcpStream")), "tcpl_accept"),
                    ("TcpStream", "read" | "read_exact") => pure(vec![Int], r(bytes()), &format!("tcp_{name}")),
                    ("TcpStream", "read_line") => pure(vec![], r(Ty::option(Str)), "tcp_read_line"),
                    ("TcpStream", "read_line_max") => pure(vec![Int], r(Ty::option(Str)), "tcp_read_line_max"),
                    ("TcpStream", "read_rest") => pure(vec![Int], r(Ty::named("Bytes")), "tcp_read_rest"),
                    ("TcpStream", "write") => pure(vec![bytes()], r(Unit), "tcp_write"),
                    ("TcpStream", "write_text") => pure(vec![Str], r(Unit), "tcp_write_text"),
                    ("TcpStream", "shutdown") => pure(vec![], Unit, "tcp_shutdown"),
                    ("TcpStream", "peer_addr") => pure(vec![], Str, "tcp_peer_addr"),
                    ("UdpSocket", "send_to") => pure(vec![bytes(), Str], r(Int), "udp_send_to"),
                    ("UdpSocket", "send_text_to") => pure(vec![Str, Str], r(Int), "udp_send_text_to"),
                    ("UdpSocket", "recv_from") => pure(vec![Int], r(Ty::named("Datagram")), "udp_recv_from"),
                    _ => None,
                }
            }
            // Behind `File`: only std.file can name these.
            (Named(s, _), "handle_open") if (s == "Fs" || s == "FsRead") && Some(e.span.file) == self.file_file => {
                pure(vec![path(), Int], fserr(Ty::named("FileHandle")), "fs_handle_open")
            }
            (Named(s, _), _) if s == "FileHandle" && Some(e.span.file) == self.file_file => {
                let res = format!("file_{name}");
                match name {
                    "read_at" => pure(vec![Int, Int], fserr(Ty::named("Bytes")), &res),
                    "write_at" => pure(vec![Int, Ty::named("Bytes")], fserr(Unit), &res),
                    "len" => pure(vec![], fserr(Int), &res),
                    "set_len" => pure(vec![Int], fserr(Unit), &res),
                    "sync" => pure(vec![Bool], fserr(Unit), &res),
                    "try_lock" => pure(vec![Bool], fserr(Bool), &res),
                    "lock_wait" => pure(vec![Bool, Duration], fserr(Bool), &res),
                    "unlock" => pure(vec![], fserr(Unit), &res),
                    "close" => pure(vec![], Unit, &res),
                    _ => None,
                }
            }
            (Named(s, _), _) if s == "Fs" || s == "FsRead" => {
                let me = Ty::named(s);
                let write = s == "Fs";
                match name {
                    "read_text" => pure(vec![path()], Ty::result(Str, Ty::named("FsError")), "fs_read_text"),
                    "read_bytes" => pure(vec![path()], fserr(Ty::named("Bytes")), "fs_read_bytes"),
                    "exists" => pure(vec![path()], Bool, "fs_exists"),
                    "list_dir" => pure(vec![path()], fserr(Ty::list(Str)), "fs_list_dir"),
                    "metadata" => pure(vec![path()], fserr(Ty::named("FileInfo")), "fs_metadata"),
                    "modified" => pure(vec![path()], fserr(Ty::named("Instant")), "fs_modified"),
                    "permissions" => pure(vec![path()], fserr(Int), "fs_permissions"),
                    "real_path" => pure(vec![path()], fserr(Str), "fs_real_path"),
                    "notifier" => pure(vec![Ty::list(path())], Ty::option(Ty::named("TcpStream")), "fs_notifier"),
                    "await_notice" => pure(vec![Ty::option(Ty::named("TcpStream")), Ty::Duration], Ty::Duration, "fs_await_notice"),
                    "set_permissions" if write => pure(vec![path(), Int], fserr(Unit), "fs_set_permissions"),
                    "under" => pure(vec![path()], me, "fs_under"),
                    "write_text" | "append_text" if write => pure(vec![path(), Str], fserr(Unit), &format!("fs_{name}")),
                    "write_bytes" | "append_bytes" if write => pure(vec![path(), Ty::named("Bytes")], fserr(Unit), &format!("fs_{name}")),
                    "create_dir" | "create_dir_all" | "remove_file" | "remove_dir" | "remove_dir_all" if write => pure(vec![path()], fserr(Unit), &format!("fs_{name}")),
                    "rename" if write => pure(vec![path(), path()], fserr(Unit), "fs_rename"),
                    "sync_dir" if write => pure(vec![path()], fserr(Unit), "fs_sync_dir"),
                    "crash" if write => pure(vec![], Unit, "fs_crash"),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Static functions of built-in types: `Float64.parse`, `Set.empty`, `Clock.fake`, ...
    pub(super) fn std_static(&mut self, e: &'a Expr, tn: &str, name: &str, args: &'a [Arg], exp: Option<&Ty>) -> Option<Ty> {
        if self.types.contains_key(tn) || !crate::builtins::has_static(tn, name) {
            return None;
        }
        let set = |t: Ty| Ty::Named("Set".into(), vec![t]);
        let pair = |a: Ty, b: Ty| Ty::Tuple(vec![a, b]);
        let (ps, ret, res): (Vec<Ty>, Ty, &str) = match (tn, name) {
            ("Float64", "parse") => (vec![Ty::Str], Ty::result(Ty::Float, Ty::Str), "parse_float"),
            ("Float64", "from_bits") => (vec![Ty::Int], Ty::Float, "float_from_bits"),
            ("Bool", "parse") => (vec![Ty::Str], Ty::result(Ty::Bool, Ty::Str), "parse_bool"),
            ("String", "from_codes") => (vec![Ty::list(Ty::Int)], Ty::Str, "from_codes"),
            ("Bytes", "empty") => (vec![], Ty::named("Bytes"), "bytes_empty"),
            ("Bytes", "from_list") => (vec![Ty::list(Ty::Int)], Ty::result(Ty::named("Bytes"), Ty::Str), "bytes_from_list"),
            ("Bytes", "from_text") => (vec![Ty::Str], Ty::named("Bytes"), "bytes_from_text"),
            ("Bytes", "from_latin1") => (vec![Ty::Str], Ty::named("Bytes"), "bytes_from_latin1"),
            ("Bytes", "zeros") => (vec![Ty::Int], Ty::named("Bytes"), "bytes_zeros"),
            ("Set", "empty") => {
                let u = self.fresh();
                self.need(&u, "Ord", "a `Set` element", e.span);
                let t = set(u);
                if let Some(x) = exp {
                    let x = self.root(x);
                    self.trial(|s| s.unify(&t, &x));
                }
                (vec![], t, "set_empty")
            }
            ("Set", "from") => {
                let u = self.fresh();
                self.need(&u, "Ord", "a `Set` element", e.span);
                let t = set(u.clone());
                if let Some(x) = exp {
                    let x = self.root(x);
                    self.trial(|s| s.unify(&t, &x));
                }
                (vec![Ty::list(u)], t, "set_from")
            }
            ("Map", "from") => {
                let (k, v) = (self.fresh(), self.fresh());
                self.need(&k, "Ord", "a `Map` key", e.span);
                let t = Ty::Map(Box::new(k.clone()), Box::new(v.clone()));
                if let Some(x) = exp {
                    let x = self.root(x);
                    self.trial(|s| s.unify(&t, &x));
                }
                (vec![Ty::list(pair(k, v))], t, "map_from")
            }
            ("Clock", "fake") => (vec![Ty::Int], Ty::named("Clock"), "clock_fake"),
            ("Rng", "seeded") => (vec![Ty::Int], Ty::named("Rng"), "rng_seeded"),
            ("SecureRandom", "fake") => (vec![Ty::Int], Ty::named("SecureRandom"), "secure_fake"),
            ("Fs", "fake") => (vec![], Ty::named("Fs"), "fs_fake"),
            ("Signals", "fake") => (vec![], Ty::named("Signals"), "signals_fake"),
            ("Net", "fake") => (vec![], Ty::named("Net"), "net_fake"),
            ("Ptr", "null") => {
                let t = self.fresh();
                let p = Ty::Named("Ptr".into(), vec![t]);
                if let Some(x) = exp {
                    let x = self.root(x);
                    self.trial(|s| s.unify(&p, &x));
                }
                (vec![], p, "ptr_null")
            }
            ("Env", "fake") => (vec![Ty::list(pair(Ty::Str, Ty::Str))], Ty::named("Env"), "env_fake"),
            ("Process", "fake") => (vec![Ty::list(Ty::named("FakeProgram"))], Ty::named("Process"), "process_fake"),
            _ => return None,
        };
        self.builtin_names(e, tn, name, args);
        if args.len() != ps.len() || args.iter().any(|a| a.inout) {
            self.err("M0202", e.span, format!("`{tn}.{name}` takes {} positional argument(s)", ps.len()));
        }
        for (a, p) in args.iter().zip(ps.iter()) {
            self.check(&a.value, Some(p));
        }
        self.core_call(e, res, &ps, &ret);
        if self.cx.in_contract && matches!(tn, "In" | "Clock" | "Rng" | "SecureRandom" | "Fs" | "Env" | "Signals") {
            self.err("M0501", e.span, "contracts cannot use capabilities");
        }
        self.ann.res.insert(e.id, Res::StaticBuiltin(n(res)));
        Some(ret)
    }
}
