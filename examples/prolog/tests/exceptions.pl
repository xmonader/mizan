t(G) :- catch((G -> writeq(true(G)) ; writeq(false(G))), error(E, _), writeq(error(E))), nl.

:- t(X is foo + 1).
:- t(X is 1 / 0).
:- t(X is 1 // 0).
:- t(X is Y + 1).
:- t(atom_length(X, N)).
:- t(atom_length(f(x), N)).
:- t(arg(x, f(a), A)).
:- t(functor(F, foo, -1)).
:- t(call(1)).
:- t(call((fail, 1))).
:- t(undefined_predicate_here(1)).
:- t(msort(a, L)).
:- t(atom_codes(A, B)).
:- t(assert((foo:-1))).
:- t(X =.. [f|_]).
:- t(number_codes(X, "3x")).
:- t(X is 7 mod -2).
:- t(X is -7 // 2).
:- t(X is 2 ** 3).
:- t(X is 2 ^ 100).
:- t(X is 7 / 2).
:- t(X is 8 / 2).
:- t(X is max(1, 1.5)).
:- t(X is truncate(-3.7)).
:- t(X is 123456789012345678901234567890 * 98765432109876543210).
:- t(1.0 == 1).
:- t(1.0 =:= 1).
:- t(compare(O, 1, 1.0)).
:- t(msort([b, f(a), "s", 1, Z, 2.0, a(z, z)], L)).

deep(N) :- N > 0, M is N - 1, deep(M).
deep(0).
:- t(deep(300000)).

% catch is transparent to backtracking and only active while its goal runs
p(1). p(2). p(3).
:- forall(catch(p(X), _, true), (write(X), nl)).
:- catch((catch(p(X), E, (write(wrong), nl)), throw(out)), out, (write(right), nl)).
:- catch(catch(throw(a), b, true), a, (write(outer_a), nl)).
:- catch((p(X), X > 1, throw(found(X))), found(N), (write(N), nl)).
:- catch(findall(X, (p(X), X > 2, throw(in_findall)), L), in_findall, (write(escaped), nl)).
:- catch(throw(f(Y)), f(Z), (writeq(caught(Y, Z)), nl)).
cleanup(G) :- catch(G, E, true), ( nonvar(E) -> write(re(E)) ; write(ok) ), nl.
:- cleanup(throw(x)), cleanup(true).

% cut
m(X) :- member(X, [a,b,c]), !.
q(X, Y) :- ( X > 0 -> Y = pos ; X < 0 -> Y = neg ; Y = zero ).
r(L) :- findall(X, (member(X, [1,2,3,4]), X mod 2 =:= 0), L).
c(X) :- G = (member(X, [1,2,3]), !), call(G).
c(9).
:- findall(X, m(X), L), write(L), nl.
:- q(5, A), q(-5, B), q(0, C), write([A,B,C]), nl.
:- r(L), write(L), nl.
:- findall(X, c(X), L), write(L), nl.

% assert, retract and the logical update view
:- dynamic(counter/1).
counter(0).
bump :- retract(counter(N)), M is N + 1, assert(counter(M)).
:- bump, bump, bump, counter(C), write(C), nl.
:- assert(n(1)), assert(n(2)), ( n(X), Y is X * 10, assert(n(Y)), fail ; true ), findall(Z, n(Z), L), write(L), nl.
:- retract(n(10)), findall(Z, n(Z), L), write(L), nl.
:- retractall(n(_)), findall(Z, n(Z), L), write(L), nl.
:- assertz((double(X, Y) :- Y is X * 2)), asserta(double(zero, zero)), double(4, A), double(zero, B), !, write(A-B), nl.
:- clause(double(X, Y), Body), writeq((double(X, Y) :- Body)), nl, fail ; true.

% sorting, strings and atoms
:- sort([c, a, b, a, 3, 1], S), msort([c, a, b, a], M), keysort([b-1, a-2, b-0, a-1], K), writeq([S, M, K]), nl.
:- atomic_list_concat([a, b, c], '-', A), atomic_list_concat(P, '-', A), writeq(A-P), nl.
:- findall(A-B, atom_concat(A, B, abc), L), writeq(L), nl.
:- findall(S, sub_atom(abcd, 1, 2, _, S), L), writeq(L), nl.
:- upcase_atom(hello, U), atom_chars(U, Cs), char_code(C, 0'z), atom_number('-42', N), writeq([U, Cs, C, N]), nl.
:- T = f(X, Y, "text", 'Quoted Atom', [1,2|X]), term_to_atom(T, A), writeq(done), nl.
:- length(L, N), N >= 2, writeq(N-L), nl, !.
:- setof(X-Y, member(X-Y, [b-1, a-2, a-1]), L), writeq(L), nl.
:- ( bagof(X, member(X, []), L) -> writeq(L) ; writeq(empty) ), nl.
:- forall(bagof(V, member(K-V, [x-1, y-2, x-3]), Vs), (writeq(K-Vs), nl)).
:- forall(setof(X, member(X-Y, [1-a, 2-b, 3-a]), L), (writeq(Y-L), nl)).
:- aggregate_all(count, member(_, [a,b]), C), aggregate_all(sum(X), member(X, [1,2,3]), S), writeq(C/S), nl.
:- op(700, xfx, ===>).
:- X = (a ===> b), writeq(X), nl, X =.. L, writeq(L), nl.
:- between(1, inf, N), N * N > 50, !, writeq(N), nl.
:- succ(S, 4), plus(2, P, 9), writeq(S-P), nl.
:- format("~t~a~10||~a~t~10+|~n", [right, left]), format("~e ~2d ~D ~a~n", [1.5, 1234, 1234567, 'x y']).
:- halt.
