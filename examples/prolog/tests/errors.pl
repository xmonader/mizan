% Bad programs report a line and keep going.
:- X = .
foo( .
a :- 1.
atom(x).
:- write(still_here), nl.
:- undefined_thing.
:- X is 2 ^ 100000000.
:- findall(x, repeat, _).
loop(L) :- loop([x|L]).
:- loop([]).
deep :- deep ; true.
:- deep.
grow(A) :- atom_concat(A, A, B), grow(B).
:- atom_codes(A, "x"), grow(A).
:- write(end), nl.
x('unterminated
