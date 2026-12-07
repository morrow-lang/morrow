fn sieve(n) {
    let composite = [];
    for i in 0..=n {
        composite.push(false);
    }
    let count = 0;
    for i in 2..=n {
        if !composite[i] {
            count += 1;
            let j = i * i;
            while j <= n {
                composite[j] = true;
                j += i;
            }
        }
    }
    count
}
