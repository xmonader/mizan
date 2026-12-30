; run-time errors stop the program with a position; this is the last thing it does
(define (show x) (write x) (newline))
(show (call-with-current-continuation (lambda (k) (dynamic-wind (lambda () (show 'in)) (lambda () (k 'out)) (lambda () (show 'after))))))
(define (f x)
  (+ x "one"))
(show 'before)
(f 1)
(show 'never)
