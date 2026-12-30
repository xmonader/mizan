% All solutions of N queens, and the first of a larger board.
queens(N, Qs) :- numlist(1, N, Ns), permutation_safe(Ns, [], Qs).
permutation_safe([], Acc, Acc).
permutation_safe(Unplaced, Safe, Qs) :-
    select(Q, Unplaced, Rest), \+ attack(Q, Safe), permutation_safe(Rest, [Q|Safe], Qs).
attack(Q, Qs) :- attack(Q, 1, Qs).
attack(X, N, [Y|_]) :- X =:= Y + N.
attack(X, N, [Y|_]) :- X =:= Y - N.
attack(X, N, [_|Ys]) :- N1 is N + 1, attack(X, N1, Ys).

count(N, C) :- findall(Q, queens(N, Q), L), length(L, C).

:- queens(8, Qs), write(Qs), nl.
:- count(6, C), write(six-C), nl.
:- count(8, C), write(eight-C), nl.
:- halt.
