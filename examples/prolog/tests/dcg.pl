% A grammar for arithmetic expressions that evaluates as it parses, over character codes.
expr(V) --> term(T), expr_rest(T, V).
expr_rest(A, V) --> "+", !, term(B), { C is A + B }, expr_rest(C, V).
expr_rest(A, V) --> "-", !, term(B), { C is A - B }, expr_rest(C, V).
expr_rest(V, V) --> [].
term(V) --> factor(F), term_rest(F, V).
term_rest(A, V) --> "*", !, factor(B), { C is A * B }, term_rest(C, V).
term_rest(V, V) --> [].
factor(V) --> "(", !, expr(V), ")".
factor(V) --> "-", !, factor(W), { V is -W }.
factor(V) --> digit(D), digits(D, V).
digit(D) --> [C], { C >= 0'0, C =< 0'9, D is C - 0'0 }.
digits(A, V) --> digit(D), !, { B is A * 10 + D }, digits(B, V).
digits(V, V) --> [].

sentence(s(NP, VP)) --> noun_phrase(NP), verb_phrase(VP).
noun_phrase(np(D, N)) --> det(D), noun(N).
verb_phrase(vp(V, NP)) --> verb(V), noun_phrase(NP).
verb_phrase(vp(V)) --> verb(V).
det(the) --> [the].  det(a) --> [a].
noun(dog) --> [dog]. noun(cat) --> [cat].
verb(sees) --> [sees]. verb(sleeps) --> [sleeps].

ab(N) --> "a", !, ab(M), { N is M + 1 }.
ab(0) --> [].

show(S) :- atom_codes(S, Cs), ( phrase(expr(V), Cs) -> write(S = V) ; write(no(S)) ), nl.

:- show('1+2*3'), show('(1+2)*3-4'), show('2*-(3+4)*100000000000000000000'), show('1+').
:- forall(phrase(sentence(T), [the, dog, sees, a, cat]), (writeq(T), nl)).
:- findall(S, (length(S, 3), phrase(sentence(_), S)), L), length(L, N), write(N), nl.
:- phrase(sentence(_), [a, cat, sleeps, soundly], Rest), writeq(Rest), nl.
:- phrase(ab(N), "aaaa"), write(N), nl.
:- halt.
