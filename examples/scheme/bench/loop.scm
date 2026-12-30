(define (run i acc)
  (if (= i 0)
      acc
      (let ((v (make-vector 4 i)))
        (run (- i 1) (+ acc (vector-ref v 3))))))
(display (run 3000000 0))
(newline)
