# ---- first method, lines 568-633 of debtap.sh (paths rewritten) ----
for debian_package_name in $(gawk '{print $1}' $(ls | grep initial-check-list)); do
    for debian_package_file in $(grep "/$debian_package_name$" $cache/debian-main-packages-files $cache/debian-non-free-packages-files $cache/debian-contrib-packages-files | grep 'bin\|opt\|\.so' | gawk '{print $1}' | sed s'/\// /g' | gawk '{print $NF}'); do
        echo $debian_package_file $(grep "^$debian_package_name$\|^$debian_package_name " $(ls | grep initial-check-list) | gawk -F : '{print $2}')
    done >> $debian_package_name-tempfile03
done

for i in $(ls | grep tempfile03); do
    for j in $(gawk '{print $1}' $i); do
        for k in $(pkgfile $j); do
            echo $k$(head -1 $i | gawk '{print $2$3}')
        done
    done >> $(echo $i | sed s'/tempfile03/tempfile04/')
done

touch tempfile05
for debian_package_name in $(gawk '{print $1}' $(ls | grep initial-check-list)); do
    grep -q "^$debian_package_name$" tempfile05 || echo $debian_package_name >> tempfile05
done

touch tempfile07
for i in $(for j in $(cat tempfile05); do echo $j-tempfile04; done); do
    k=$(echo $i | sed s'/tempfile04/tempfile06/')
    l=$(sort $i | uniq -c | gawk '{print $1}' | sort -n | tail -1)
    if [[ $(sort $i | uniq -c | gawk '{print $1}' | sort -n | grep "^$l$" | wc -l) -ge 2 ]]; then
        for m in $(cat $i); do
            for n in $(sort $i | uniq -c | gawk '{print $1,$2}' | sort -n | grep "^$l " | gawk '{print $2}'); do
                echo $m | grep "^$n$"
            done
        done >> $k
        if [[ $(grep -q -E "^core(-testing)?/|^extra(-testing)?/|^multilib(-testing)?/" $k; echo $?) == 0 ]]; then
            grep -E "^core(-testing)?/|^extra(-testing)?/|^multilib(-testing)?/" $k | head -1 | gawk -F / '{print $2}' >> tempfile07
        else
            head -1 $k | gawk -F / '{print $2}' >> tempfile07
        fi
    elif [[ $(sort $i | uniq -c | gawk '{print $1}' | sort -n | grep "^$l$" | wc -l) -eq 1 ]]; then
        sort $i | uniq -c | gawk '{print $1,$2}' | sort -n | grep "^$l " | gawk -F / '{print $2}' >> tempfile07
    else
        echo >> tempfile07
    fi
done

cat tempfile07 | sed s'/=/ = /g' | sed s'/>/ > /g' | sed s'/</ < /g' | sed s'/>  =/>=/g' | sed s'/<  =/<=/g' | sed s'/^lib32-\|-multilib$//g' > tempfile08

if [[ $(cat tempfile08 | wc -l) == 0 ]]; then
    echo >> tempfile08
fi

cat tempfile08 | while read line; do
    if [[ $(echo "$line" | wc -w) -eq 0 ]]; then
        echo >> final-check-list
    elif [[ $(echo "$line" | wc -w) -eq 1 ]] || [[ $(echo "$line" | wc -w) -eq 3 ]]; then
        echo "$line" | gawk '{print $1,$2,$3}' >> final-check-list
    elif [[ $(echo "$line" | wc -w) -eq 5 ]]; then
        echo "$line" | gawk '{print $1,$2,$3}' >> final-check-list
        echo "$line" | gawk '{print $1,$4,$5}' >> final-check-list
    fi
done
