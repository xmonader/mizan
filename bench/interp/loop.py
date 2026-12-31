def main():
    t = 0
    for i in range(2000000):
        t += i * i % 7
    print(t)
main()
