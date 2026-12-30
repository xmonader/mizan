% Logical inferences per second on naive reverse of 30 elements: 496 per reverse.
app([], L, L).
app([H|T], L, [H|R]) :- app(T, L, R).
nrev([], []).
nrev([H|T], R) :- nrev(T, RT), app(RT, [H], R).

loop(0, _) :- !.
loop(N, L) :- \+ \+ nrev(L, _), M is N - 1, loop(M, L).

bench(N) :-
    numlist(1, 30, L),
    statistics(runtime, [T0, _]), loop(N, L), statistics(runtime, [T1, _]),
    Ms is max(1, T1 - T0), LIPS is N * 496 * 1000 // Ms,
    write(ms-Ms), nl, write(lips-LIPS), nl.

:- bench(20000).
:- halt.
