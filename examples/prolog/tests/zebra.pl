% Who owns the zebra, and who drinks water?
right_of(A, B, [B, A | _]).
right_of(A, B, [_ | T]) :- right_of(A, B, T).
next_to(A, B, L) :- right_of(A, B, L) ; right_of(B, A, L).

zebra(Zebra, Water) :-
    Hs = [house(norwegian,_,_,_,_), _, house(_,_,_,milk,_), _, _],
    member(house(englishman,_,_,_,red), Hs),
    right_of(house(_,_,_,_,green), house(_,_,_,_,ivory), Hs),
    next_to(house(norwegian,_,_,_,_), house(_,_,_,_,blue), Hs),
    member(house(_,kools,_,_,yellow), Hs),
    member(house(spaniard,_,dog,_,_), Hs),
    member(house(_,_,_,coffee,green), Hs),
    member(house(ukrainian,_,_,tea,_), Hs),
    member(house(_,old_gold,snails,_,_), Hs),
    next_to(house(_,chesterfield,_,_,_), house(_,_,fox,_,_), Hs),
    next_to(house(_,kools,_,_,_), house(_,_,horse,_,_), Hs),
    member(house(_,lucky_strike,_,orange_juice,_), Hs),
    member(house(japanese,parliament,_,_,_), Hs),
    member(house(Water,_,_,water,_), Hs),
    member(house(Zebra,_,zebra,_,_), Hs).

:- zebra(Z, W), write(zebra-Z), nl, write(water-W), nl.
:- halt.
