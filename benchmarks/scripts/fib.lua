-- Naive recursive Fibonacci: fib(22) = 17711 in 57,313 calls.
local function fib_rec(n)
  if n < 2 then
    return n
  end
  return fib_rec(n - 1) + fib_rec(n - 2)
end

fib = fib_rec
