-- Sieve of Eratosthenes: number of primes <= n (303 for n = 2000).
function sieve(n)
  local composite = {}
  for i = 0, n do
    composite[i] = false
  end
  local count = 0
  for i = 2, n do
    if not composite[i] then
      count = count + 1
      for j = i * i, n, i do
        composite[j] = true
      end
    end
  end
  return count
end
