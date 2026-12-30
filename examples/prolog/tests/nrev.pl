% Naive reverse, the classic measure of logical inferences.
app([], L, L).
app([H|T], L, [H|R]) :- app(T, L, R).
nrev([], []).
nrev([H|T], R) :- nrev(T, RT), app(RT, [H], R).

loop(0, _) :- !.
loop(N, L) :- \+ \+ nrev(L, _), M is N - 1, loop(M, L).

:- numlist(1, 30, L), nrev(L, R), write(R), nl.
:- numlist(1, 30, L), loop(300, L), write(done), nl.
:- halt.
