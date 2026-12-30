; Equivalents of the well-known R5RS pitfall tests. Each line prints the expected value.
(define (check name value) (display name) (display " ") (write value) (newline))

; 1.1 letrec with call/cc restores correctly
(check "1.1" (let ((cont #f))
  (letrec ((x (call-with-current-continuation (lambda (c) (set! cont c) 0)))
           (y (call-with-current-continuation (lambda (c) (set! cont c) 0))))
    (if cont
        (let ((c cont)) (set! cont #f) (set! x 1) (set! y 1) (c 0))
        (+ x y)))))
; 1.2 call/cc applied to itself
(check "1.2" (letrec ((a (lambda () (call/cc (lambda (k) (k 1)))))) (a)))
(check "1.3" (let ((r (call/cc call/cc))) (if (procedure? r) (r (lambda (x) 'done)) r)))
; 2.1
(check "2.1" (call/cc (lambda (c) (0 (c 1)))))
; 3.1 hygiene: a macro must not capture the user's names
(define-syntax my-or
  (syntax-rules () ((_) #f) ((_ e) e) ((_ e r ...) (let ((temp e)) (if temp temp (my-or r ...))))))
(check "3.1" (let ((temp 5)) (my-or #f temp)))
; 3.2 the template's free names mean what they meant at the definition
(define-syntax my-if (syntax-rules () ((_ a b c) (if a b c))))
(check "3.2" (let ((if list)) (my-if #t 1 2)))
; 3.3
(check "3.3" (let-syntax ((foo (syntax-rules () ((_ expr) (+ expr 1)))))
  (let ((+ *)) (foo 3))))
; 3.4 nested macro defining macro
(define-syntax be-like-begin
  (syntax-rules ()
    ((be-like-begin name)
     (define-syntax name
       (syntax-rules ()
         ((name expr (... ...)) (begin expr (... ...))))))))
(be-like-begin sequence)
(check "3.4" (sequence 1 2 3 4))
; 3.5 literals are compared by binding
(define-syntax kw (syntax-rules (=>) ((_ a => b) (list a b)) ((_ a b c) 'other)))
(check "3.5" (list (kw 1 => 2) (let ((=> 5)) (kw 1 => 2))))
; 4.1 case sensitivity of chars is preserved, identifiers fold
(check "4.1" (eq? 'abc 'ABC))
; 4.2 else shadowed
(check "4.2" (let ((else #f)) (cond (#f 1) (else 2) )))
; 5.1 define a name used as a macro keyword
(check "5.1" (let loop ((list '(1 2 3)) (acc '())) (if (null? list) acc (loop (cdr list) (cons (car list) acc)))))
; 6.1 internal definitions see each other
(check "6.1" (let () (define (ev? n) (if (= n 0) #t (od? (- n 1)))) (define (od? n) (if (= n 0) #f (ev? (- n 1)))) (ev? 1001)))
; 7.1 dynamic-wind with escape and re-entry
(check "7.1" (let ((path '()) (c #f))
  (let ((add (lambda (s) (set! path (cons s path)))))
    (dynamic-wind (lambda () (add 'connect))
                  (lambda () (add (call/cc (lambda (c0) (set! c c0) 'talk1))))
                  (lambda () (add 'disconnect)))
    (if (< (length path) 4) (c 'talk2) (reverse path)))))
; 7.2 nested winds left and entered in order
(check "7.2" (let ((log '()) (k #f) (again #t))
  (define (note x) (set! log (cons x log)))
  (dynamic-wind (lambda () (note 'a)) (lambda () (dynamic-wind (lambda () (note 'b)) (lambda () (call/cc (lambda (c) (set! k c))) (note 'body)) (lambda () (note 'b2)))) (lambda () (note 'a2)))
  (if again (begin (set! again #f) (k 1)) (reverse log))))
; 8.1 multiple values
(check "8.1" (call-with-values (lambda () (values 1 2 3)) list))
(check "8.2" (call-with-values (lambda () (values)) (lambda () 'none)))
(check "8.3" (call-with-values * -))
; 9.1 a generator re-entered many times
(define (make-gen lst)
  (define return #f)
  (define (next)
    (for-each (lambda (x) (call/cc (lambda (r) (set! next (lambda () (r #f))) (return x)))) lst)
    (return 'end))
  (lambda () (call/cc (lambda (r) (set! return r) (next)))))
(define g (make-gen '(1 2 3)))
(check "9.1" (let* ((a (g)) (b (g)) (c (g)) (d (g))) (list a b c d)))
; 10.1 amb by re-entry
(check "10.1" (let ((fail-stack '()))
  (define (amb choices)
    (call/cc (lambda (k)
      (for-each (lambda (c) (call/cc (lambda (next) (set! fail-stack (cons next fail-stack)) (k c)))) choices)
      (no))))
  (define (no) (let ((next (car fail-stack))) (set! fail-stack (cdr fail-stack)) (next #f)))
  (let ((a (amb '(1 2 3 4 5 6 7))) (b (amb '(1 2 3 4 5 6 7))) (c (amb '(1 2 3 4 5 6 7))))
    (if (and (= (+ (* a a) (* b b)) (* c c)) (< a b)) (list a b c) (no)))))
; 11 promises
(define p (let ((count 5)) (define p (delay (begin (set! count (- count 1)) (if (<= count 0) 'done (begin (force p) 'again))))) p))
(check "11.1" (force p))
(check "11.2" (let ((r (delay (begin (display "once ") 1)))) (+ (force r) (force r))))
; 12 quasiquote nesting
(check "12.1" `(1 `(2 ,(3 ,(+ 2 2))) ,(+ 1 4)))
(check "12.2" `#(1 ,(+ 1 1) ,@(list 3 4) 5))
(check "12.3" `(1 . ,(+ 1 1)))
(define-syntax while
  (syntax-rules ()
    ((_ c body ...) (let lp () (when c body ... (lp))))))
(check "13.1" (let ((i 0) (s 0)) (while (< i 5) (set! s (+ s i)) (set! i (+ i 1))) s))
(define-syntax my-let*
  (syntax-rules () ((_ () e ...) (let () e ...)) ((_ ((x v) rest ...) e ...) (let ((x v)) (my-let* (rest ...) e ...)))))
(check "13.2" (my-let* ((a 1) (b (+ a 1))) (* a b)))
(define-syntax tails (syntax-rules () ((_ (a ... z) (b . c)) '(z a ... b c))))
(check "13.3" (tails (1 2 3 4) (5 6 7)))
(define-syntax deep (syntax-rules () ((_ (a b ...) ...) '((a ...) (b ... ...)))))
(check "13.4" (deep (1 2 3) (4) (5 6)))
(define-syntax vec (syntax-rules () ((_ #(a ...)) (list a ...))))
(check "13.5" (vec #(1 2 3)))
