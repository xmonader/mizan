% All solutions of 10 queens.
attack(X, N, [Y|_]) :- X =:= Y + N.
attack(X, N, [Y|_]) :- X =:= Y - N.
attack(X, N, [_|Ys]) :- N1 is N + 1, attack(X, N1, Ys).

place([], _, []).
place(Unplaced, Safe, [Q|Qs]) :-
    select(Q, Unplaced, Rest), \+ attack(Q, 1, Safe), place(Rest, [Q|Safe], Qs).

:- numlist(1, 10, Ns), statistics(runtime, [T0,_]), findall(Q, place(Ns, [], Q), L), statistics(runtime, [T1,_]),
   length(L, C), write(C), nl, Ms is T1 - T0, write(ms-Ms), nl.
:- halt.
