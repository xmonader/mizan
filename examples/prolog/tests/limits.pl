% Deep terms, long clause bodies and deep recursion stay within the process.
mk(0, T, T) :- !.
mk(N, A, T) :- M is N - 1, mk(M, f(A), T).
conj(0, true) :- !.
conj(N, (true, C)) :- M is N - 1, conj(M, C).
nest(0) :- !.
nest(N) :- M is N - 1, catch(nest(M), nothing, true).
len([], 0).
len([_|T], N) :- len(T, M), N is M + 1.

:- mk(200000, a, T), copy_term(T, C), C == T, assert(big(T)), big(B), findall(B, true, [U]), U == T, write(copied), nl.
:- mk(200000, a, T), format(atom(A), "~q", [T]), atom_length(A, N), write(N), nl.
:- conj(100000, C), assert((c :- C)), c, write(long_body), nl.
:- nest(100000), write(nested_catch), nl.
:- numlist(1, 300000, L), len(L, N), write(N), nl.
:- mk(100000, a, T), catch(X is T, error(E, _), true), writeq(E), nl.
:- halt.
